//! Outgoing email over SMTP, and the languages it is written in.

use std::{convert::Infallible, time::Duration};

use axum::{
    extract::FromRequestParts,
    http::{header::ACCEPT_LANGUAGE, request::Parts},
};
use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, MultiPart},
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use uuid::Uuid;

use crate::config::ConfigError;

const SEND_TIMEOUT: Duration = Duration::from_secs(15);

/// No `Debug`, because the credentials hold a password.
#[derive(Clone)]
pub struct MailConfig {
    pub host: String,
    pub port: u16,
    pub tls: Tls,
    pub credentials: Option<Credentials>,
    pub from: Mailbox,
}

impl MailConfig {
    pub fn read(optional: impl Fn(&'static str) -> Option<String>) -> Result<Self, ConfigError> {
        let required = |name| optional(name).ok_or(ConfigError::Missing(name));
        let invalid = |name, reason: &str| ConfigError::Invalid(name, reason.into());

        let host = required("D2D_SMTP_HOST")?;
        let from = required("D2D_SMTP_FROM")?
            .parse::<Mailbox>()
            .map_err(|_| invalid("D2D_SMTP_FROM", "it is not an email address"))?;
        let parameters = || {
            TlsParameters::new(host.clone())
                .map_err(|error| invalid("D2D_SMTP_HOST", &error.to_string()))
        };
        let (tls, default_port) = match optional("D2D_SMTP_TLS").as_deref() {
            None | Some("starttls") => (Tls::Required(parameters()?), 587),
            Some("tls") => (Tls::Wrapper(parameters()?), 465),
            Some("none") => (Tls::None, 25),
            Some(_) => return Err(invalid("D2D_SMTP_TLS", "use starttls, tls or none")),
        };
        let port = optional("D2D_SMTP_PORT").map_or(Ok(default_port), |port| {
            port.trim()
                .parse()
                .map_err(|_| invalid("D2D_SMTP_PORT", "it is not a port number"))
        })?;
        let credentials = match (optional("D2D_SMTP_USERNAME"), optional("D2D_SMTP_PASSWORD")) {
            (None, None) => None,
            (Some(_), Some(_)) if matches!(tls, Tls::None) => {
                return Err(invalid(
                    "D2D_SMTP_TLS",
                    "a password must not travel without TLS",
                ));
            }
            (Some(username), Some(password)) => Some(Credentials::new(username, password)),
            (None, Some(_)) => return Err(ConfigError::Missing("D2D_SMTP_USERNAME")),
            (Some(_), None) => return Err(ConfigError::Missing("D2D_SMTP_PASSWORD")),
        };

        Ok(Self {
            host,
            port,
            tls,
            credentials,
            from,
        })
    }
}

/// The content of one email, as plain text and as HTML.
pub struct Letter {
    pub subject: &'static str,
    pub text: String,
    pub html: String,
}

#[derive(Clone)]
pub struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Mailer {
    pub fn new(config: &MailConfig) -> Self {
        let mut transport =
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(config.host.as_str())
                .port(config.port)
                .tls(config.tls.clone())
                .timeout(Some(SEND_TIMEOUT));
        if let Some(credentials) = &config.credentials {
            transport = transport.credentials(credentials.clone());
        }
        Self {
            transport: transport.build(),
            from: config.from.clone(),
        }
    }

    /// A failure goes to the log, without the recipient and the content.
    pub async fn send(&self, to: &str, letter: Letter) {
        // The same parser that accepted the address, so the mail goes to exactly that one.
        let Ok(to) = to.parse::<Address>() else {
            tracing::error!("an email has a recipient that is not an address");
            return;
        };
        let message_id = format!("<{}@{}>", Uuid::now_v7(), self.from.email.domain());
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(letter.subject)
            .message_id(Some(message_id))
            .multipart(MultiPart::alternative_plain_html(letter.text, letter.html));
        let Ok(message) = message else {
            tracing::error!("an email could not be built");
            return;
        };
        match self.transport.send(message).await {
            Ok(_) => {}
            // The reply of a mail server can quote the address, so only its code is logged.
            Err(error) => match error.status() {
                Some(code) => tracing::error!(%code, "the mail server refused an email"),
                None => tracing::error!(%error, "could not send an email"),
            },
        }
    }
}

/// The language of the request, from `Accept-Language`. English when it names neither.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Language {
    En,
    Vi,
}

impl Language {
    pub fn preferred(accept_language: &str) -> Self {
        let mut best = (Self::En, 0.0);
        for entry in accept_language.split(',') {
            let mut parts = entry.split(';');
            let tag = parts.next().unwrap_or_default().trim();
            let language = match tag.split('-').next().unwrap_or_default() {
                primary if primary.eq_ignore_ascii_case("en") => Self::En,
                primary if primary.eq_ignore_ascii_case("vi") => Self::Vi,
                _ => continue,
            };
            let quality = parts
                .find_map(|part| part.trim().strip_prefix("q="))
                .map_or(1.0, |quality| quality.parse().unwrap_or(0.0));
            if quality > best.1 {
                best = (language, quality);
            }
        }
        best.0
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Language {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let header = parts.headers.get(ACCEPT_LANGUAGE);
        let header = header.and_then(|value| value.to_str().ok());
        Ok(Self::preferred(header.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_with_the_highest_quality_wins() {
        for (header, language) in [
            ("", Language::En),
            ("fr-FR,fr;q=0.9", Language::En),
            ("vi-VN,vi;q=0.9,en;q=0.8", Language::Vi),
            ("en;q=0.5,vi;q=0.9", Language::Vi),
            ("fr, en;q=0.8, vi;q=0.7", Language::En),
            ("vi;q=0", Language::En),
        ] {
            assert_eq!(Language::preferred(header), language, "{header}");
        }
    }
}
