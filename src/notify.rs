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
    /// A template in lgjt mailer; `None` sends plain text.
    pub template: Option<String>,
}

/// What one mail says about an alarm.
pub struct Mail<'a> {
    pub word: &'a str,
    pub message: &'a str,
    pub reference: &'a str,
    pub source: &'a str,
    /// Status colour for HTML templates.
    pub color: &'a str,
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
                Some(Mailer { url, key, to, from: get("MAIL_FROM"), template: get("MAIL_TEMPLATE") })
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
    async fn send(&self, http: &reqwest::Client, mail: &Mail<'_>) -> anyhow::Result<()> {
        let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
        let subject = clean(&format!("{}: {}", mail.word, mail.message));
        if let Some(template) = &self.template {
            // `rubrik` and `meddelande` are what the built-in `lgjt` template asks
            // for; the rest are there for templates of your own.
            let vars = serde_json::json!({
                "rubrik": mail.word,
                "meddelande": format!("{} ({} from {})", mail.message, mail.reference, mail.source),
                "status": mail.word,
                "message": mail.message,
                "ref": mail.reference,
                "source": mail.source,
                "color": mail.color,
            });
            let status = self.post(http, serde_json::json!(
                { "subject": subject, "template": template, "vars": vars })).await?;
            if status.is_success() {
                return Ok(());
            }
            // A missing template, or a field we do not fill in, must not keep
            // the alarm from arriving.
            anyhow::ensure!(status == reqwest::StatusCode::BAD_REQUEST, "mailer answered {status}");
            tracing::warn!(%template, "the mailer refused the template, sending plain text");
        }
        let text = format!("{}\n\n{} from {}\n", mail.message, mail.reference, mail.source);
        let status = self.post(http, serde_json::json!({ "subject": subject, "text": text })).await?;
        anyhow::ensure!(status.is_success(), "mailer answered {status}");
        Ok(())
    }

    async fn post(&self, http: &reqwest::Client, mut body: serde_json::Value) -> anyhow::Result<reqwest::StatusCode> {
        body["to"] = serde_json::json!(self.to);
        if let Some(from) = &self.from {
            body["from"] = from.clone().into();
        }
        let res = http
            .post(format!("{}/api/send", self.url.trim_end_matches('/')))
            .bearer_auth(&self.key)
            .json(&body)
            .send()
            .await?;
        Ok(res.status())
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
                let word = word.to_uppercase();
                let mail = Mail {
                    word: &word,
                    message: &a.message,
                    reference: &a.reference,
                    source: &a.source,
                    color: match (word.as_str(), a.status.as_str()) {
                        ("CLEARED", _) => "#067647",
                        (_, "critical") => "#c4271b",
                        _ => "#a15c00",
                    },
                };
                match mailer.send(http, &mail).await {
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, routing::post, Json, Router};
    use std::sync::{Arc, Mutex};

    /// A mailer that knows only the templates in `known`, like the real one:
    /// anything else answers 400.
    async fn fake(known: &'static [&'static str]) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let app = Router::new().route(
            "/api/send",
            post(move |Json(body): Json<serde_json::Value>| async move {
                let ok = body["template"].as_str().map_or(true, |t| known.contains(&t));
                log.lock().unwrap().push(body);
                if ok { StatusCode::ACCEPTED } else { StatusCode::BAD_REQUEST }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen)
    }

    fn mailer(url: String, template: &str) -> Mailer {
        let env = |k: &str| match k {
            "MAILER_URL" => Some(url.clone()),
            "MAILER_KEY" => Some("key".into()),
            "MAIL_TO" => Some("a@example.com".into()),
            "MAIL_TEMPLATE" => Some(template.to_string()),
            _ => None,
        };
        Config::from_env(env).unwrap().mailer.unwrap()
    }

    const MAIL: Mail = Mail { word: "CRITICAL", message: "disk full", reference: "SH-1", source: "shawk", color: "#c4271b" };

    #[tokio::test]
    async fn mails_through_the_template() {
        let (url, seen) = fake(&["lgjt"]).await;
        mailer(url, "lgjt").send(&http(), &MAIL).await.unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["template"], "lgjt");
        assert_eq!(seen[0]["subject"], "CRITICAL: disk full");
        assert_eq!(seen[0]["vars"], serde_json::json!({
            "rubrik": "CRITICAL", "meddelande": "disk full (SH-1 from shawk)",
            "status": "CRITICAL", "message": "disk full", "ref": "SH-1", "source": "shawk", "color": "#c4271b",
        }));
        assert!(seen[0].get("text").is_none(), "the mailer rejects text with a template");
    }

    #[tokio::test]
    async fn a_broken_template_still_gets_the_alarm_out_as_text() {
        let (url, seen) = fake(&[]).await;
        mailer(url, "missing").send(&http(), &MAIL).await.unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1]["text"], "disk full\n\nSH-1 from shawk\n");
        assert!(seen[1].get("template").is_none());
    }

    #[tokio::test]
    async fn no_template_means_plain_text() {
        let (url, seen) = fake(&[]).await;
        mailer(url, "").send(&http(), &MAIL).await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
