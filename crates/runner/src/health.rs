//! Local Unix domain socket health server and client for the runner.

use std::{
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::watch,
    task::JoinHandle,
    time::timeout,
};

use crate::client::Status;

const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
const SOCKET_MODE: u32 = 0o600;

/// Connection state reported by the local health socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Connecting,
    Online,
    Offline,
    Refused,
}

impl From<&Status> for HealthState {
    fn from(status: &Status) -> Self {
        match status {
            Status::Connecting => Self::Connecting,
            Status::Online(_) => Self::Online,
            Status::Offline => Self::Offline,
            Status::Refused(_) => Self::Refused,
        }
    }
}

/// JSON payload returned by [`HealthServer`] and parsed by [`check_health`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthStatus {
    pub state: HealthState,
    pub version: String,
    pub fingerprint: String,
}

/// Errors binding or querying the health Unix socket.
#[derive(Debug, thiserror::Error)]
pub enum HealthError {
    #[error("health socket {} failed: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("health check on {} timed out", path.display())]
    TimedOut { path: PathBuf },
    #[error("health response from {} was invalid JSON", path.display())]
    InvalidResponse { path: PathBuf },
}

/// Serves current runner [`HealthStatus`] on a `0600` Unix domain socket.
pub struct HealthServer {
    path: PathBuf,
    task: JoinHandle<()>,
}

impl HealthServer {
    /// Binds a Unix socket at `path` (removing any stale socket) and accepts status queries.
    pub fn bind(
        path: &Path,
        status: watch::Receiver<Status>,
        fingerprint: String,
    ) -> Result<Self, HealthError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|source| HealthError::Io {
                    path: parent.to_owned(),
                    source,
                })?;
        }

        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(HealthError::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        }

        let listener = UnixListener::bind(path).map_err(|source| HealthError::Io {
            path: path.to_owned(),
            source,
        })?;
        fs::set_permissions(path, Permissions::from_mode(SOCKET_MODE)).map_err(|source| {
            HealthError::Io {
                path: path.to_owned(),
                source,
            }
        })?;

        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let state = HealthState::from(&*status.borrow());
                let payload = HealthStatus {
                    state,
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    fingerprint: fingerprint.clone(),
                };
                tokio::spawn(async move {
                    if let Ok(mut bytes) = serde_json::to_vec(&payload) {
                        bytes.push(b'\n');
                        let _ = stream.write_all(&bytes).await;
                        let _ = stream.shutdown().await;
                    }
                });
            }
        });

        Ok(Self {
            path: path.to_owned(),
            task,
        })
    }
}

impl Drop for HealthServer {
    fn drop(&mut self) {
        self.task.abort();
        let _ = fs::remove_file(&self.path);
    }
}

/// Queries a running [`HealthServer`] at `path` with a 2-second timeout.
pub async fn check_health(path: &Path) -> Result<HealthStatus, HealthError> {
    let io_err = |source| HealthError::Io {
        path: path.to_owned(),
        source,
    };
    let bytes = timeout(HEALTH_TIMEOUT, async {
        let mut stream = UnixStream::connect(path).await.map_err(io_err)?;
        let mut buf = Vec::with_capacity(256);
        stream.read_to_end(&mut buf).await.map_err(io_err)?;
        Ok::<Vec<u8>, HealthError>(buf)
    })
    .await
    .map_err(|_| HealthError::TimedOut {
        path: path.to_owned(),
    })??;

    serde_json::from_slice(&bytes).map_err(|_| HealthError::InvalidResponse {
        path: path.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use data2dash_protocol::{
        Peer,
        limits::Timing,
        transport::{Frame, Transport, TransportError},
    };
    use futures_util::{SinkExt, stream};
    use tokio::sync::watch;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let base = std::env::temp_dir();
            let dir = if base.as_os_str().len() > 50 {
                PathBuf::from("/tmp")
            } else {
                base
            };
            Self(dir.join(format!("d2d-h-{:x}", fastrand::u64(..))))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dummy_peer() -> Peer {
        let transport = Transport::new(
            futures_util::sink::drain::<Frame>().sink_map_err(|_| TransportError::Lost),
            stream::pending(),
        );
        let (peer, _conn) = Peer::new(
            transport,
            1,
            std::sync::Arc::new(data2dash_protocol::Handlers::new()),
            Timing::default(),
        );
        peer
    }

    #[tokio::test]
    async fn reports_status_transitions_recovers_stale_socket_and_cleans_up_on_drop() {
        let dir = TempDir::new();
        let sock = dir.0.join("run/health.sock");
        fs::create_dir_all(sock.parent().unwrap()).unwrap();
        // Plant a stale file where the socket will bind.
        fs::write(&sock, b"stale").unwrap();

        let (tx, rx) = watch::channel(Status::Connecting);
        let server = HealthServer::bind(&sock, rx, "fp-test-123".to_owned()).unwrap();

        let mode = fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let st = check_health(&sock).await.unwrap();
        assert_eq!(st.state, HealthState::Connecting);
        assert_eq!(st.fingerprint, "fp-test-123");

        tx.send_replace(Status::Online(dummy_peer()));
        let st = check_health(&sock).await.unwrap();
        assert_eq!(st.state, HealthState::Online);

        tx.send_replace(Status::Offline);
        let st = check_health(&sock).await.unwrap();
        assert_eq!(st.state, HealthState::Offline);

        tx.send_replace(Status::Refused("revoked".to_owned()));
        let st = check_health(&sock).await.unwrap();
        assert_eq!(st.state, HealthState::Refused);

        drop(server);
        assert!(!sock.exists());
    }
}
