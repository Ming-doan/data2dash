//! The part of the platform that knows runners, in memory, so that the test needs no database.

use std::sync::{Arc, Mutex};

use data2dash_protocol::{
    handshake::AuthChannel,
    identity::{Base64, Challenge, Context, Paired, PairingCode, Proof, PublicKeys},
    message::{Hello, refusal},
};
use data2dash_server::{
    features::runners::{AuthError, Authenticated, RunnerAuth, RunnerIdentity, Sighting},
    http::client_ip::ClientIp,
};
use futures_util::future::BoxFuture;
use uuid::Uuid;

/// A pairing code and the runner that it makes.
struct MemoryRunner {
    code: String,
    runner_id: Uuid,
    keys: Option<PublicKeys>,
    revoked: bool,
    login_refused: bool,
}

struct MemoryAuthState {
    runners: Vec<MemoryRunner>,
    account_id: Uuid,
    login_count: usize,
}

#[derive(Clone)]
pub struct MemoryRunnerAuth {
    platform: String,
    inner: Arc<Mutex<MemoryAuthState>>,
}

impl MemoryRunnerAuth {
    pub fn new(platform: String, codes: &[&str]) -> Self {
        let runners = codes.iter().map(|code| MemoryRunner {
            code: PairingCode::parse(code).unwrap().to_string(),
            runner_id: Uuid::now_v7(),
            keys: None,
            revoked: false,
            login_refused: false,
        });
        Self {
            platform,
            inner: Arc::new(Mutex::new(MemoryAuthState {
                runners: runners.collect(),
                account_id: Uuid::now_v7(),
                login_count: 0,
            })),
        }
    }

    /// Reads or changes the runner of the code with this number.
    fn runner<T>(&self, number: usize, read: impl FnOnce(&mut MemoryRunner) -> T) -> T {
        read(&mut self.inner.lock().unwrap().runners[number])
    }

    pub fn is_paired(&self, number: usize) -> bool {
        self.runner(number, |runner| runner.keys.is_some())
    }

    pub fn is_revoked(&self, number: usize) -> bool {
        self.runner(number, |runner| runner.revoked)
    }

    pub fn runner_id(&self, number: usize) -> Uuid {
        self.runner(number, |runner| runner.runner_id)
    }

    pub fn refuse_login(&self, number: usize) {
        self.runner(number, |runner| runner.login_refused = true);
    }

    pub fn login_count(&self) -> usize {
        self.inner.lock().unwrap().login_count
    }
}

impl RunnerAuth for MemoryRunnerAuth {
    fn authenticate<'a>(
        &'a self,
        hello: &'a Hello,
        _address: ClientIp,
        channel: &'a mut AuthChannel<'_>,
    ) -> BoxFuture<'a, Result<Authenticated, AuthError>> {
        Box::pin(async move {
            let mut nonce = Base64([0; 32]);
            getrandom::fill(&mut nonce.0).unwrap();
            channel
                .send(&Challenge {
                    platform: self.platform.clone(),
                    nonce,
                })
                .await?;
            let context = Context {
                platform: &self.platform,
                versions: hello.versions,
                nonce: &nonce,
            };
            match channel.receive().await? {
                Proof::Pair(pairing) => {
                    pairing
                        .verify(context)
                        .map_err(|_| AuthError::Refused(refusal::UNAUTHORIZED))?;
                    let (runner_id, account_id) = {
                        let mut st = self.inner.lock().unwrap();
                        let code = pairing.code.to_string();
                        let account_id = st.account_id;
                        let runner = st
                            .runners
                            .iter_mut()
                            .find(|runner| runner.code == code && !runner.revoked)
                            .ok_or(AuthError::Refused(refusal::PAIRING_CODE_INVALID))?;
                        runner.keys = Some(pairing.keys);
                        (runner.runner_id, account_id)
                    };
                    channel.send(&Paired { runner_id }).await?;
                    Ok(Authenticated {
                        identity: RunnerIdentity {
                            runner_id,
                            account_id,
                        },
                        instance_id: pairing.instance_id,
                    })
                }
                Proof::Login(login) => {
                    let runner_id = login.runner_id;
                    let (account_id, signing_key, revoked) = {
                        let mut st = self.inner.lock().unwrap();
                        st.login_count += 1;
                        let runner = st
                            .runners
                            .iter()
                            .find(|runner| runner.runner_id == runner_id && !runner.login_refused);
                        let (keys, revoked) = runner
                            .and_then(|runner| Some((runner.keys?, runner.revoked)))
                            .ok_or(AuthError::Refused(refusal::UNAUTHORIZED))?;
                        (st.account_id, keys.signing_key, revoked)
                    };
                    login
                        .verify(&signing_key, context)
                        .map_err(|_| AuthError::Refused(refusal::UNAUTHORIZED))?;
                    if revoked {
                        return Err(AuthError::Refused(refusal::REVOKED));
                    }
                    Ok(Authenticated {
                        identity: RunnerIdentity {
                            runner_id,
                            account_id,
                        },
                        instance_id: login.instance_id,
                    })
                }
            }
        })
    }

    fn seen<'a>(
        &'a self,
        identity: RunnerIdentity,
        _sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>> {
        let st = self.inner.lock().unwrap();
        let mut runners = st.runners.iter();
        let active =
            runners.any(|runner| runner.runner_id == identity.runner_id && !runner.revoked);
        Box::pin(async move { Ok(active) })
    }

    fn revoke(&self, identity: RunnerIdentity) -> BoxFuture<'_, Result<bool, AuthError>> {
        for runner in &mut self.inner.lock().unwrap().runners {
            runner.revoked |= runner.runner_id == identity.runner_id;
        }
        Box::pin(async { Ok(true) })
    }
}
