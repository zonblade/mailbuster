pub mod sendmail;

use std::env;

use lettre::message::MessageBuilder;
use lettre::transport::smtp::AsyncSmtpTransport;
use lettre::{AsyncTransport, Tokio1Executor};

use sendmail::SendmailBackend;

pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub pool_size: u32,
    pub default_from: String,
}

pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    default_from: String,
}

#[derive(Debug)]
pub struct EmailMessage {
    pub from: Option<String>,
    pub to: String,
    pub subject: String,
    pub body: String,
}

impl SmtpConfig {
    pub fn from_env() -> Self {
        Self {
            host: env::var("SMTP_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: env::var("SMTP_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(25),
            pool_size: env::var("SMTP_POOL_SIZE")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(16),
            default_from: env::var("MAIL_FROM").unwrap_or_else(|_| "mailer@localhost".into()),
        }
    }
}

impl SmtpMailer {
    pub fn new(config: &SmtpConfig) -> Self {
        use lettre::transport::smtp::PoolConfig;

        let pool = PoolConfig::new()
            .max_size(config.pool_size)
            .idle_timeout(std::time::Duration::from_secs(120));

        let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host)
            .port(config.port)
            .pool_config(pool)
            .build();
        tracing::info!(
            host = %config.host,
            port = config.port,
            pool_size = config.pool_size,
            "async smtp mailer initialized"
        );
        Self {
            transport,
            default_from: config.default_from.clone(),
        }
    }

    pub async fn send(&self, msg: &EmailMessage) -> Result<(), String> {
        let from = msg.from.as_deref().unwrap_or(&self.default_from);

        let is_html = msg.body.trim_start().starts_with('<')
            || msg.body.to_lowercase().contains("<html");

        let email = {
            let builder = MessageBuilder::new()
                .from(
                    format!("Mailer <{from}>")
                        .parse()
                        .map_err(|e: lettre::address::AddressError| format!("{e}"))?,
                )
                .to(msg
                    .to
                    .parse()
                    .map_err(|e: lettre::address::AddressError| format!("{e}"))?)
                .subject(&msg.subject);

            if is_html {
                builder
                    .header(lettre::message::header::ContentType::TEXT_HTML)
                    .body(msg.body.clone())
            } else {
                builder.body(msg.body.clone())
            }
        }
        .map_err(|e| format!("{e}"))?;

        self.transport
            .send(email)
            .await
            .map_err(|e: lettre::transport::smtp::Error| format!("{e}"))?;

        tracing::info!(to = %msg.to, subject = %msg.subject, "email sent async");
        Ok(())
    }
}

pub enum SendBackend {
    Lettre(SmtpMailer),
    Sendmail(SendmailBackend),
}

impl SendBackend {
    pub async fn send(&self, from: &str, to: &str, subject: &str, body: &str) -> Result<(), String> {
        match self {
            Self::Lettre(m) => {
                m.send(&EmailMessage {
                    from: Some(from.to_string()),
                    to: to.to_string(),
                    subject: subject.to_string(),
                    body: body.to_string(),
                })
                .await
            }
            Self::Sendmail(s) => s.send(from, to, subject, body).await,
        }
    }

    pub fn from_env() -> Self {
        let backend = env::var("SEND_BACKEND").unwrap_or_else(|_| "sendmail".into());
        let smtp_config = SmtpConfig::from_env();
        match backend.as_str() {
            "sendmail" => {
                let path =
                    env::var("SENDMAIL_PATH").unwrap_or_else(|_| "/usr/sbin/sendmail".into());
                tracing::info!("using sendmail backend: {path}");
                Self::Sendmail(SendmailBackend::new(&path, &smtp_config.default_from))
            }
            _ => {
                tracing::info!("using lettre SMTP backend");
                Self::Lettre(SmtpMailer::new(&smtp_config))
            }
        }
    }
}
