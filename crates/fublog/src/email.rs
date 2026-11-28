//! Email notifications via SMTP (same `EMAIL_SMTP_*` variables as the TypeScript version).

use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::Mailbox,
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};

use crate::{repo, state::AppState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpSecurity {
    /// Plain connection upgraded with STARTTLS (default port 587). Outside production, servers
    /// without STARTTLS support (e.g. mailhog) are accepted.
    StartTls,
    /// TLS from the start (default port 465)
    Tls,
}

#[derive(Clone, Debug)]
pub struct EmailConfig {
    pub host: String,
    pub port: u16,
    pub from: String,
    pub security: SmtpSecurity,
    pub credentials: Option<(String, String)>,
}

impl EmailConfig {
    /// `None` (emails disabled) if `EMAIL_SMTP_HOST` or `EMAIL_SMTP_FROM` is missing.
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let security = match var("EMAIL_SMTP_SECURITY").as_deref() {
            Some("STARTTLS") => SmtpSecurity::StartTls,
            _ => SmtpSecurity::Tls,
        };
        let default_port = if security == SmtpSecurity::StartTls { 587 } else { 465 };
        let config = EmailConfig {
            host: var("EMAIL_SMTP_HOST")?,
            from: var("EMAIL_SMTP_FROM")?,
            port: var("EMAIL_SMTP_PORT").and_then(|p| p.parse().ok()).unwrap_or(default_port),
            security,
            credentials: var("EMAIL_SMTP_USER").zip(var("EMAIL_SMTP_PASSWORD")),
        };
        Some(config)
    }
}

pub struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    description: String,
}

impl Mailer {
    pub fn new(config: &EmailConfig, is_production: bool) -> anyhow::Result<Self> {
        let tls_parameters = TlsParameters::new(config.host.clone())?;
        let tls = match config.security {
            SmtpSecurity::Tls => Tls::Wrapper(tls_parameters),
            SmtpSecurity::StartTls if is_production => Tls::Required(tls_parameters),
            SmtpSecurity::StartTls => Tls::Opportunistic(tls_parameters),
        };
        let mut builder =
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host).port(config.port).tls(tls);
        if let Some((user, password)) = &config.credentials {
            builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
        } else if is_production {
            tracing::warn!(
                "📭 🗝 No username/password set for sending email! Are you sure, that your SMTP server does not need any authentication?"
            );
        }
        Ok(Mailer {
            transport: builder.build(),
            from: config.from.parse()?,
            description: format!(
                "{}:{} ({:?}) {}",
                config.host,
                config.port,
                config.security,
                if config.credentials.is_some() { "with username/password" } else { "with NO AUTHENTICATION!" }
            ),
        })
    }

    /// Logs whether a connection to the SMTP server can be established.
    pub async fn check_connection(&self) {
        match self.transport.test_connection().await {
            Ok(true) => tracing::info!("📬 ✅ SMTP connection for sending e-mails works: {}", self.description),
            Ok(false) | Err(_) => {
                tracing::error!("📭 ❌ Failed to establish SMTP connection for sending e-mails: {}", self.description)
            }
        }
    }

    pub async fn send(&self, to: &[String], subject: &str, body: String) -> anyhow::Result<()> {
        let mut message = Message::builder().from(self.from.clone()).subject(subject);
        for address in to {
            message = message.to(address.parse()?);
        }
        self.transport.send(message.body(body)?).await?;
        Ok(())
    }
}

/// Tells all admins about a new user (in the background, failures are only logged).
pub fn notify_admins_about_registration(state: &AppState, username: String) {
    let Some(mailer) = state.mailer.clone() else {
        tracing::info!("No SMTP server configured, admins are not notified about new user '{username}'");
        return;
    };
    let db = state.db.clone();
    let base_url = state.config.base_url.clone();
    tokio::spawn(async move {
        let admins = match repo::admin_emails(&db).await {
            Ok(admins) => admins,
            Err(e) => return tracing::error!("Failed to load admins: {e}"),
        };
        if admins.is_empty() {
            return tracing::warn!(
                "There are no admins yet. No notification email is sent about new user '{username}'."
            );
        }
        let body = format!(
            "Hi admins,\na new user '{username}' registered at {base_url} .\n\
             Visit {base_url}/administration in order to give them some permissions.\n\n\
             Kind regards,\nYour fuBlog"
        );
        match mailer.send(&admins, "New user registered", body).await {
            Ok(()) => tracing::info!("Notified {} admin(s) about new user '{username}'", admins.len()),
            Err(e) => tracing::error!("Failed to send email notification about new user '{username}': {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_from_env() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(key, _)| *key == k).map(|(_, v)| v.to_string())
        };
        assert!(EmailConfig::from_env(vars(&[("EMAIL_SMTP_HOST", "localhost")])).is_none());
        let c = EmailConfig::from_env(vars(&[
            ("EMAIL_SMTP_HOST", "localhost"),
            ("EMAIL_SMTP_FROM", "fublog@localhost"),
            ("EMAIL_SMTP_SECURITY", "STARTTLS"),
        ]))
        .unwrap();
        assert_eq!((c.port, c.security), (587, SmtpSecurity::StartTls));
        assert!(c.credentials.is_none());
        let c = EmailConfig::from_env(vars(&[("EMAIL_SMTP_HOST", "h"), ("EMAIL_SMTP_FROM", "f@h")])).unwrap();
        assert_eq!((c.port, c.security), (465, SmtpSecurity::Tls));
    }
}
