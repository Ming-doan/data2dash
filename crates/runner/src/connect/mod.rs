//! The way to the server: directly or through a proxy, with TLS, up to an open websocket.

mod address;
mod proxy;
mod tls;
mod websocket;

use std::io;

use data2dash_protocol::transport::Transport;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};

pub use self::{address::ServerAddress, proxy::ProxySettings, tls::Trust};

/// How this machine reaches the internet.
pub struct Network {
    pub proxy: ProxySettings,
    pub trust: Trust,
}

/// Wrong settings. The texts never quote a value, because a proxy address can hold a password.
#[derive(Debug, thiserror::Error)]
#[error("{name} is not valid: {reason}")]
pub struct SettingError {
    pub name: &'static str,
    pub reason: &'static str,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("the network: {0}")]
    Network(#[from] io::Error),
    #[error("the proxy: {0}")]
    Proxy(io::Error),
    #[error("the proxy answered with status {0}")]
    ProxyRefused(u16),
    #[error("TLS: {0}")]
    Tls(io::Error),
    #[error("the server answered with status {0}")]
    Status(u16),
    #[error("the server does not speak websocket")]
    NoWebsocket,
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}
/// TCP, TLS, or TLS inside of the TLS of a proxy.
type BoxStream = Box<dyn Stream>;

pub async fn open(server: &ServerAddress, network: &Network) -> Result<Transport, ConnectError> {
    let stream = match network.proxy.for_server(server) {
        Some(proxy) => proxy::tunnel(proxy, server, &network.trust).await?,
        None => tcp(server.host(), server.port()).await?,
    };
    let stream = if server.is_https() {
        let tls = network.trust.connect(server.host(), stream).await;
        tls.map_err(ConnectError::Tls)?
    } else {
        stream
    };
    websocket::open(server, stream).await
}

async fn tcp(host: &str, port: u16) -> io::Result<BoxStream> {
    // IPv6 addresses have brackets in a URL.
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let stream = TcpStream::connect((host, port)).await?;
    stream.set_nodelay(true)?;
    Ok(Box::new(stream))
}
