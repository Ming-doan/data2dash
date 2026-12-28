//! Networks for tests: a relay whose cable can be cut, a proxy and a TLS front.

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{
    RootCertStore, ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use tokio_rustls::TlsAcceptor;

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Forwards connections to `target`. While it is cut, connections stay open and nothing arrives,
/// as when a cable is pulled or a router forgets a connection.
pub struct Relay {
    pub address: SocketAddr,
    is_cut: watch::Sender<bool>,
}

impl Relay {
    pub async fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let is_cut = watch::Sender::new(false);
        let cut = is_cut.clone();
        tokio::spawn(async move {
            loop {
                let (near, _) = listener.accept().await.unwrap();
                let (near_read, near_write) = near.into_split();
                let far = TcpStream::connect(target).await.unwrap();
                let (far_read, far_write) = far.into_split();
                tokio::spawn(forward(near_read, far_write, cut.subscribe()));
                tokio::spawn(forward(far_read, near_write, cut.subscribe()));
            }
        });
        Self { address, is_cut }
    }

    pub fn cut(&self) {
        self.is_cut.send_replace(true);
    }

    /// New connections work again. Those from before stay dead.
    pub fn repair(&self) {
        self.is_cut.send_replace(false);
    }
}

async fn forward(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    mut is_cut: watch::Receiver<bool>,
) {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        tokio::select! {
            biased;
            () = async { drop(is_cut.wait_for(|is_cut| *is_cut).await) } => break,
            read = from.read(&mut buffer) => match read {
                Ok(length) if length > 0 => {
                    if to.write_all(&buffer[..length]).await.is_err() {
                        return;
                    }
                }
                _ => return,
            }
        }
    }
    // Both ends stay open and hear nothing.
    std::future::pending().await
}

/// A certificate authority that exists only while the test runs.
pub struct Authority(CertifiedIssuer<'static, KeyPair>);

impl Authority {
    pub fn new() -> Self {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        Self(CertifiedIssuer::self_signed(params, key).unwrap())
    }

    pub fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots.add(self.0.der().clone()).unwrap();
        roots
    }

    pub fn pem(&self) -> String {
        self.0.pem()
    }

    fn acceptor(&self, name: &str) -> TlsAcceptor {
        let key = KeyPair::generate().unwrap();
        let params = CertificateParams::new([name.to_owned()]).unwrap();
        let certificate: CertificateDer = params.signed_by(&key, &self.0).unwrap().into();
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], PrivateKeyDer::from(key))
            .unwrap();
        Arc::new(config).into()
    }

    /// Ends TLS for `name` in front of `target`, as nginx does.
    pub async fn front(&self, name: &str, listener: TcpListener, target: SocketAddr) {
        let acceptor = self.acceptor(name);
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let mut stream = acceptor.accept(stream).await?;
                    let mut target = TcpStream::connect(target).await?;
                    copy_bidirectional(&mut stream, &mut target).await
                });
            }
        });
    }
}

/// An outgoing proxy with a login. It is the only one who knows where `server_name` is.
pub struct Proxy {
    pub address: SocketAddr,
    pub tunnels: Arc<AtomicUsize>,
}

impl Proxy {
    /// `user:p@ss`
    const LOGIN: &str = "Proxy-Authorization: Basic dXNlcjpwQHNz\r\n";

    /// With `tls`, the way to the proxy itself is encrypted too.
    pub async fn start(server_name: &str, target: SocketAddr, tls: Option<&Authority>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let tunnels = Arc::new(AtomicUsize::new(0));
        let opened = tunnels.clone();
        let acceptor = tls.map(|authority| authority.acceptor("localhost"));
        let expected = format!("CONNECT {server_name}:443 HTTP/1.1\r\n");
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (acceptor, expected, opened) =
                    (acceptor.clone(), expected.clone(), opened.clone());
                tokio::spawn(async move {
                    let mut stream: Box<dyn Stream> = match acceptor {
                        Some(acceptor) => Box::new(acceptor.accept(stream).await?),
                        None => Box::new(stream),
                    };
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(stream.read_u8().await?);
                    }
                    let request = String::from_utf8(request).unwrap();
                    assert!(request.starts_with(&expected), "{request}");
                    if !request.contains(Self::LOGIN) {
                        let answer = "HTTP/1.1 407 Login required\r\nContent-Length: 0\r\n\r\n";
                        return stream.write_all(answer.as_bytes()).await;
                    }
                    opened.fetch_add(1, Ordering::Relaxed);
                    let answer = "HTTP/1.1 200 Connection established\r\nVia: test\r\n\r\n";
                    stream.write_all(answer.as_bytes()).await?;
                    let mut target = TcpStream::connect(target).await?;
                    copy_bidirectional(&mut stream, &mut target).await?;
                    Ok(())
                });
            }
        });
        Self { address, tunnels }
    }
}
