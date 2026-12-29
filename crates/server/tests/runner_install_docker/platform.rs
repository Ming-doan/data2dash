//! The part of the platform that knows runners, in memory, so that the test needs no database.

use std::sync::{Arc, Mutex};

use data2dash_protocol::{
    handshake::AuthChannel,
    identity::{Base64, Challenge, Context, Paired, Proof, PublicKeys},
    message::{Hello, refusal},
};
use data2dash_server::{
    features::runners::{AuthError, Authenticated, RunnerAuth, RunnerIdentity, Sighting},
    http::client_ip::ClientIp,
};
use futures_util::future::BoxFuture;
use uuid::Uuid;

#[derive(Default)]
struct MemoryAuthState {
    expected_code: String,
    runner_id: Uuid,
    account_id: Uuid,
    keys: Option<PublicKeys>,
    revoked: bool,
    login_count: usize,
}

#[derive(Clone)]
pub struct MemoryRunnerAuth {
    platform: String,
    inner: Arc<Mutex<MemoryAuthState>>,
}

impl MemoryRunnerAuth {
    pub fn new(platform: String, expected_code: &str, runner_id: Uuid, account_id: Uuid) -> Self {
        Self {
            platform,
            inner: Arc::new(Mutex::new(MemoryAuthState {
                expected_code: expected_code.to_owned(),
                runner_id,
                account_id,
                ..Default::default()
            })),
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.inner.lock().unwrap().revoked
    }

    pub fn runner_id(&self) -> Uuid {
        self.inner.lock().unwrap().runner_id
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
                        if st.revoked || pairing.code.to_string() != st.expected_code {
                            return Err(AuthError::Refused(refusal::PAIRING_CODE_INVALID));
                        }
                        st.keys = Some(pairing.keys);
                        (st.runner_id, st.account_id)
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
                    let (runner_id, account_id, signing_key, revoked) = {
                        let mut st = self.inner.lock().unwrap();
                        let keys = st.keys.ok_or(AuthError::Refused(refusal::UNAUTHORIZED))?;
                        st.login_count += 1;
                        (st.runner_id, st.account_id, keys.signing_key, st.revoked)
                    };
                    if login.runner_id != runner_id {
                        return Err(AuthError::Refused(refusal::UNAUTHORIZED));
                    }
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
        _identity: RunnerIdentity,
        _sighting: Sighting<'a>,
    ) -> BoxFuture<'a, Result<bool, AuthError>> {
        let revoked = self.is_revoked();
        Box::pin(async move { Ok(!revoked) })
    }

    fn revoke(&self, _identity: RunnerIdentity) -> BoxFuture<'_, Result<bool, AuthError>> {
        self.inner.lock().unwrap().revoked = true;
        Box::pin(async { Ok(true) })
    }
}
