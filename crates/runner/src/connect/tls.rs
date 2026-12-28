use std::{io, sync::Arc};

use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName};
use tokio_rustls::TlsConnector;

use super::BoxStream;

/// The certificate authorities that this runner trusts.
#[derive(Clone)]
pub struct Trust {
    connector: TlsConnector,
}

impl Trust {
    /// The authorities of the system. `SSL_CERT_FILE` and `SSL_CERT_DIR` replace them, for example
    /// with the authority of a company proxy that opens TLS.
    pub fn system() -> io::Result<Self> {
        let mut roots = RootCertStore::empty();
        let found = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(found.certs);
        if roots.is_empty() {
            return Err(io::Error::other(
                "this system has no trusted certificate authorities",
            ));
        }
        Ok(Self::only(roots))
    }

    pub fn only(roots: RootCertStore) -> Self {
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .expect("aws-lc supports the default versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
        // Websockets start as HTTP/1.1.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Self {
            connector: Arc::new(config).into(),
        }
    }

    pub(super) async fn connect(&self, host: &str, stream: BoxStream) -> io::Result<BoxStream> {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
        Ok(Box::new(self.connector.connect(name, stream).await?))
    }
}
