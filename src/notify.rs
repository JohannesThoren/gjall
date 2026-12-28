//! Mail through lgjt mailer, tickets by webhook, and our own heartbeat.

use crate::{db, rules};
use chrono::Utc;
use sqlx::PgPool;
use std::time::Duration;

#[derive(Clone)]
pub struct Mailer {
    pub url: String,
    pub key: String,
    pub to: Vec<String>,
    pub from: Option<String>,
}

pub struct Config {
    pub mailer: Option<Mailer>,
    pub ticket_url: Option<String>,
    pub ticket_token: Option<String>,
    pub heartbeat_url: Option<String>,
}

impl Config {
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let get = |k: &str| env(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let mailer = match get("MAILER_URL") {
            None => None,
            Some(url) => {
                let key = get("MAILER_KEY").ok_or_else(|| anyhow::anyhow!("MAILER_KEY is required"))?;
                let to: Vec<String> = get("MAIL_TO")
                    .unwrap_or_default()
                    .split(',')
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect();
                anyhow::ensure!(!to.is_empty(), "MAIL_TO is required");
                Some(Mailer { url, key, to, from: get("MAIL_FROM") })
            }
        };
        Ok(Self {
            mailer,
            ticket_url: get("TICKET_WEBHOOK_URL"),
            ticket_token: get("TICKET_WEBHOOK_TOKEN"),
            heartbeat_url: get("HEARTBEAT_URL"),
        })
    }
}

pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

impl Mailer {
    async fn send(&self, http: &reqwest::Client, subject: &str, text: &str) -> anyhow::Result<()> {
        let subject: String = subject.chars().filter(|c| !c.is_control()).collect();
        let mut body = serde_json::json!({ "to": self.to, "subject": subject, "text": text });
        if let Some(from) = &self.from {
            body["from"] = from.clone().into();
        }
        let res = http
            .post(format!("{}/api/send", self.url.trim_end_matches('/')))
            .bearer_auth(&self.key)
            .json(&body)
            .send()
            .await?;
        anyhow::ensure!(res.status().is_success(), "mailer answered {}", res.status());
        Ok(())
    }
}

/// Posts one alarm to the ticket system and stores the number it answers with.
pub async fn create_ticket(
    pool: &PgPool,
    http: &reqwest::Client,
    config: &Config,
    a: &db::Alarm,
) -> anyhow::Result<()> {
    let url = config.ticket_url.as_ref().ok_or_else(|| anyhow::anyhow!("no ticket system"))?;
    let mut req = http.post(url).json(&serde_json::json!({
        "ref": a.reference, "source": a.source, "status": a.status,
        "message": a.message, "opened_at": a.opened_at,
    }));
    if let Some(token) = &config.ticket_token {
        req = req.bearer_auth(token);
    }
    let res = req.send().await.map_err(reqwest::Error::without_url)?;
    anyhow::ensure!(res.status().is_success(), "ticket system answered {}", res.status());
    let answer: serde_json::Value = res.json().await.unwrap_or_default();
    let number: Option<String> =
        answer["ticket"].as_str().map(|t| t.chars().filter(|c| !c.is_control()).take(100).collect());
    db::ticket_sent(pool, a, number.as_deref()).await?;
    Ok(())
}

async fn round(pool: &PgPool, http: &reqwest::Client, config: &Config) -> anyhow::Result<()> {
    let now = Utc::now();
    for a in db::to_watch(pool).await? {
        let acked = a.acked_by.is_some();
        if let Some(mailer) = &config.mailer {
            let word = match a.mail_due.as_deref() {
                Some("cleared") => Some("cleared"),
                Some(_) => Some(a.status.as_str()),
                None if rules::remind(now, acked, a.mailed_at) => Some("reminder"),
                None => None,
            };
            if let Some(word) = word {
                let subject = format!("{}: {}", word.to_uppercase(), a.message);
                let text = format!("{}\n\n{} from {}\n", a.message, a.reference, a.source);
                match mailer.send(http, &subject, &text).await {
                    Ok(()) => db::mailed(pool, a.id, a.mail_due.as_deref()).await?,
                    Err(e) => tracing::error!(error = %e, "could not mail, will retry"),
                }
            }
        } else if a.mail_due.is_some() {
            db::mailed(pool, a.id, a.mail_due.as_deref()).await?;
        }
        // Closed alarms are only here for their last mail.
        let open = a.mail_due.as_deref() != Some("cleared");
        if open && config.ticket_url.is_some()
            && rules::escalate(now, acked, a.ticket_sent_at.is_some(), a.critical_since)
        {
            if let Err(e) = create_ticket(pool, http, config, &a).await {
                tracing::error!(error = %e, "could not create a ticket, will retry");
            }
        }
    }
    Ok(())
}

pub async fn run(pool: PgPool, config: std::sync::Arc<Config>) {
    let http = http();
    let mut interval = tokio::time::interval(Duration::from_secs(10));
    let mut ticks: u64 = 0;
    loop {
        interval.tick().await;
        if ticks % 360 == 0 {
            if let Err(e) = db::trim(&pool).await {
                tracing::error!(error = %e, "could not trim old alarms");
            }
        }
        match round(&pool, &http, &config).await {
            Err(e) => tracing::error!(error = %e, "alarm round failed"),
            // Once a minute, and only while the alarm work actually works.
            Ok(()) if ticks % 6 == 0 => {
                if let Some(url) = &config.heartbeat_url {
                    if let Err(e) = http.get(url).send().await {
                        tracing::warn!(error = %e.without_url(), "heartbeat failed");
                    }
                }
            }
            Ok(()) => {}
        }
        ticks += 1;
    }
}
