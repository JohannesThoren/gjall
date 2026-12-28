use crate::rules::{change, Change, Status};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

const HISTORY_DAYS: i32 = 90;

#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct Alarm {
    pub id: i64,
    pub source: String,
    #[sqlx(rename = "ref")]
    #[serde(rename = "ref")]
    pub reference: String,
    pub status: String,
    pub message: String,
    pub details: serde_json::Value,
    pub opened_at: DateTime<Utc>,
    pub critical_since: Option<DateTime<Utc>>,
    pub acked_by: Option<String>,
    pub ticket: Option<String>,
    pub ticket_sent_at: Option<DateTime<Utc>>,
    pub mail_due: Option<String>,
    pub mailed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct Entry {
    pub time: DateTime<Utc>,
    pub source: String,
    #[sqlx(rename = "ref")]
    #[serde(rename = "ref")]
    pub reference: String,
    pub status: String,
    pub message: String,
}

fn status_of(s: &str) -> Status {
    if s == "critical" { Status::Critical } else { Status::Warning }
}

async fn log<'e>(
    db: impl sqlx::PgExecutor<'e>,
    source: &str,
    reference: &str,
    status: &str,
    message: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO history (source, ref, status, message) VALUES ($1, $2, $3, $4)")
        .bind(source)
        .bind(reference)
        .bind(status)
        .bind(message)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn receive(
    pool: &PgPool,
    source: &str,
    reference: &str,
    status: Status,
    message: &str,
    details: &serde_json::Value,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let current: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, status FROM alarms
         WHERE source = $1 AND ref = $2 AND closed_at IS NULL FOR UPDATE",
    )
    .bind(source)
    .bind(reference)
    .fetch_optional(&mut *tx)
    .await?;
    let what = change(current.as_ref().map(|(_, s)| status_of(s)), status);
    let id = current.map(|(id, _)| id);
    let query = match what {
        Change::Nothing => return Ok(()),
        Change::Open => {
            sqlx::query(
                "INSERT INTO alarms (source, ref, status, message, critical_since, mail_due, details)
                 VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'critical' THEN now() END, 'open', $5)",
            )
            .bind(source)
            .bind(reference)
            .bind(status.as_str())
            .bind(message)
            .bind(details)
            .execute(&mut *tx)
            .await?;
            None
        }
        // Worse than what someone took on, so it has to be taken again.
        Change::Worse => Some(
            "UPDATE alarms SET status = $2, message = $3, critical_since = now(), details = $4,
             acked_by = NULL, mail_due = 'worse' WHERE id = $1",
        ),
        Change::Better => Some(
            "UPDATE alarms SET status = $2, message = $3, critical_since = NULL, details = $4 WHERE id = $1",
        ),
        Change::Clear => Some(
            "UPDATE alarms SET closed_at = now(), mail_due = 'cleared', message = $3, details = $4
             WHERE id = $1 AND $2 = 'ok'",
        ),
    };
    if let Some(sql) = query {
        sqlx::query(sql)
            .bind(id)
            .bind(status.as_str())
            .bind(message)
            .bind(details)
            .execute(&mut *tx)
            .await?;
    }
    log(&mut *tx, source, reference, status.as_str(), message).await?;
    tx.commit().await
}

/// Critical first, then oldest.
pub async fn open(pool: &PgPool) -> sqlx::Result<Vec<Alarm>> {
    sqlx::query_as(
        "SELECT * FROM alarms WHERE closed_at IS NULL
         ORDER BY status <> 'critical', opened_at, id",
    )
    .fetch_all(pool)
    .await
}

pub async fn get_open(pool: &PgPool, id: i64) -> sqlx::Result<Option<Alarm>> {
    sqlx::query_as("SELECT * FROM alarms WHERE id = $1 AND closed_at IS NULL")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Acknowledging again only adds a ticket number. `false` if it is not open.
pub async fn ack(pool: &PgPool, id: i64, by: &str, ticket: Option<&str>) -> sqlx::Result<bool> {
    let Some(a) = get_open(pool, id).await? else { return Ok(false) };
    if a.acked_by.is_some() && (ticket.is_none() || ticket == a.ticket.as_deref()) {
        return Ok(true);
    }
    sqlx::query(
        "UPDATE alarms SET acked_by = COALESCE(acked_by, $2), ticket = COALESCE($3, ticket)
         WHERE id = $1",
    )
    .bind(id)
    .bind(by)
    .bind(ticket)
    .execute(pool)
    .await?;
    let note = ticket.map_or(String::new(), |t| format!(" ({t})"));
    let line = format!("acknowledged by {by}{note}: {}", a.message);
    log(pool, &a.source, &a.reference, &a.status, &line).await?;
    Ok(true)
}

pub async fn close(pool: &PgPool, id: i64, by: &str) -> sqlx::Result<bool> {
    let Some(a) = get_open(pool, id).await? else { return Ok(false) };
    sqlx::query("UPDATE alarms SET closed_at = now(), mail_due = NULL WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    let line = format!("closed by {by}: {}", a.message);
    log(pool, &a.source, &a.reference, "ok", &line).await?;
    Ok(true)
}

/// Open alarms, and closed ones that still have a mail to send.
pub async fn to_watch(pool: &PgPool) -> sqlx::Result<Vec<Alarm>> {
    sqlx::query_as("SELECT * FROM alarms WHERE closed_at IS NULL OR mail_due IS NOT NULL ORDER BY id")
        .fetch_all(pool)
        .await
}

pub async fn mailed(pool: &PgPool, id: i64, due: Option<&str>) -> sqlx::Result<()> {
    // Keep a newer `mail_due` that arrived while the mail was on its way.
    sqlx::query(
        "UPDATE alarms SET mailed_at = now(),
         mail_due = CASE WHEN mail_due IS NOT DISTINCT FROM $2 THEN NULL ELSE mail_due END
         WHERE id = $1",
    )
    .bind(id)
    .bind(due)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn ticket_sent(pool: &PgPool, a: &Alarm, ticket: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE alarms SET ticket_sent_at = now(), ticket = COALESCE($2, ticket) WHERE id = $1")
        .bind(a.id)
        .bind(ticket)
        .execute(pool)
        .await?;
    let number = ticket.map_or(String::new(), |t| format!(" {t}"));
    let line = format!("ticket{number} created: {}", a.message);
    log(pool, &a.source, &a.reference, &a.status, &line).await
}

pub async fn history(pool: &PgPool) -> sqlx::Result<Vec<Entry>> {
    sqlx::query_as("SELECT time, source, ref, status, message FROM history ORDER BY id DESC LIMIT 200")
        .fetch_all(pool)
        .await
}

pub async fn trim(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM history WHERE time < now() - make_interval(days => $1)")
        .bind(HISTORY_DAYS)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM alarms WHERE closed_at < now() - make_interval(days => $1)")
        .bind(HISTORY_DAYS)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn source_of(pool: &PgPool, key_hash: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT name FROM sources WHERE key_hash = $1")
        .bind(key_hash)
        .fetch_optional(pool)
        .await
}
