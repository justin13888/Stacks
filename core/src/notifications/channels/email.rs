//! Email, through the administrator's SMTP server.

use chrono::{DateTime, Utc};
use lettre::message::Mailbox;
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::extension::ClientId;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use uuid::Uuid;

use super::DELIVERY_TIMEOUT;
use crate::config::models::{SmtpConfig, SmtpSecurity};
use crate::notifications::error::{DeliveryFailure, FailureKind};

/// The codes an SMTP server refuses a sign-in with (RFC 4954 section 6).
const AUTH_REFUSED: [u16; 4] = [530, 534, 535, 538];

/// Mails notifications.
pub struct EmailChannel {
    smtp: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl EmailChannel {
    /// # Errors
    ///
    /// When the sender is not an address, or the host cannot be one. Nothing
    /// is contacted.
    pub fn new(config: &SmtpConfig) -> Result<Self, String> {
        type Smtp = AsyncSmtpTransport<Tokio1Executor>;
        let from: Mailbox = config
            .from
            .parse()
            .map_err(|e| format!("WW_SMTP_FROM: {e}"))?;
        let builder = match config.security {
            SmtpSecurity::Starttls => Smtp::starttls_relay(&config.host),
            SmtpSecurity::Tls => Smtp::relay(&config.host),
            SmtpSecurity::None => Ok(Smtp::builder_dangerous(&config.host)),
        }
        .map_err(|e| format!("WW_SMTP_HOST: {e}"))?;
        let mut builder = builder
            .port(config.port)
            .timeout(Some(DELIVERY_TIMEOUT))
            .hello_name(ClientId::Domain(from.email.domain().to_owned()));
        if let Some((username, password)) = &config.credentials {
            builder = builder.credentials(Credentials::new(username.clone(), password.clone()));
        }
        Ok(Self {
            smtp: builder.build(),
            from,
        })
    }

    /// Connect, secure the connection and sign in, then hang up.
    pub(super) async fn check(&self) -> Result<(), DeliveryFailure> {
        match self.smtp.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(DeliveryFailure::new(
                FailureKind::Server,
                "the mail server closed the connection",
            )),
            Err(e) => Err(failure(&e)),
        }
    }

    /// Mail one message to `to`. Its `Message-ID` and date come from the
    /// batch, so a mail program shows a repeated one once.
    pub(crate) async fn send(
        &self,
        batch: Uuid,
        written: DateTime<Utc>,
        to: &str,
        title: &str,
        body: &str,
    ) -> Result<(), DeliveryFailure> {
        let unusable = |what: &str| {
            DeliveryFailure::new(FailureKind::Refused, format!("{what} cannot be mailed"))
        };
        let to = to
            .parse()
            .map_err(|_| unusable("the address the identity provider gave"))?;
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(title)
            .date(written.into())
            .message_id(Some(format!("<{batch}@{}>", self.from.email.domain())))
            .header(ContentType::TEXT_PLAIN)
            .body(body.to_owned())
            .map_err(|_| unusable("the message"))?;
        self.smtp
            .send(message)
            .await
            .map(|_| ())
            .map_err(|e| failure(&e))
    }
}

/// The failure an SMTP error is: the server's status code, never its text,
/// which may repeat the address.
fn failure(e: &lettre::transport::smtp::Error) -> DeliveryFailure {
    if let Some(code) = e.status() {
        let code = u16::from(code);
        let kind = match code {
            code if AUTH_REFUSED.contains(&code) => FailureKind::Credentials,
            400..500 => FailureKind::Server,
            _ => FailureKind::Refused,
        };
        return DeliveryFailure::new(kind, format!("the mail server answered {code}"));
    }
    if e.is_timeout() {
        return DeliveryFailure::new(
            FailureKind::Timeout,
            format!(
                "the mail server did not answer within {} seconds",
                DELIVERY_TIMEOUT.as_secs()
            ),
        );
    }
    if e.is_tls() {
        return DeliveryFailure::new(
            FailureKind::Unreachable,
            "the mail server's TLS certificate or handshake was refused",
        );
    }
    let mut source = std::error::Error::source(e);
    // What the client itself objects to, in its own fixed words: the server
    // offers no STARTTLS, or no way to sign in.
    if let (true, Some(why)) = (e.is_client(), source) {
        return DeliveryFailure::new(FailureKind::Server, format!("the mail server: {why}"));
    }
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return DeliveryFailure::new(
                FailureKind::Unreachable,
                format!("the mail server could not be reached: {}", io.kind()),
            );
        }
        source = cause.source();
    }
    DeliveryFailure::new(
        FailureKind::Unreachable,
        "the connection to the mail server failed",
    )
}
