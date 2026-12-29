//! gjall: one place where alarms from every system land.

mod db;
mod login_limit;
mod notify;
mod rules;
mod session;
mod users;
mod web;

use rand::RngCore;
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;

const USAGE: &str =
    "usage: gjall [adduser <name> | deluser <name> | users | addsource <name> | delsource <name> | sources]";

async fn command(pool: &sqlx::PgPool, args: &[String]) -> anyhow::Result<()> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["addsource", name] => {
            anyhow::ensure!(users::valid_username(name), "a name is a-z, 0-9, dot, dash and underscore");
            let mut bytes = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut bytes);
            let key = format!("gjall_{}", hex::encode(bytes));
            sqlx::query(
                "INSERT INTO sources (name, key_hash) VALUES ($1, $2)
                 ON CONFLICT (name) DO UPDATE SET key_hash = $2",
            )
            .bind(name)
            .bind(web::hash_key(&key))
            .execute(pool)
            .await?;
            println!("key for {name}, shown only now:\n{key}");
        }
        ["delsource", name] => {
            let done = sqlx::query("DELETE FROM sources WHERE name = $1").bind(name).execute(pool).await?;
            anyhow::ensure!(done.rows_affected() > 0, "no source called {name}");
        }
        ["sources"] => {
            let names: Vec<String> =
                sqlx::query_scalar("SELECT name FROM sources ORDER BY name").fetch_all(pool).await?;
            names.iter().for_each(|n| println!("{n}"));
        }
        ["adduser", ..] | ["deluser", ..] | ["users"] => users::command(pool, args).await?,
        _ => anyhow::bail!(USAGE),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let env = |k: &str| std::env::var(k).ok();
    let url = env("DATABASE_URL").unwrap_or_else(|| "postgres://gjall:gjall@localhost:5432/gjall".into());
    let pool = PgPoolOptions::new().connect(&url).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        return command(&pool, &args).await;
    }

    let config = Arc::new(notify::Config::from_env(env)?);
    if config.mailer.is_none() {
        tracing::info!("MAILER_URL is unset - mail is off");
    }
    let api_key = env("API_KEY").map(|k| k.trim().to_string()).filter(|k| k.len() >= 16);
    if api_key.is_none() {
        tracing::warn!("API_KEY is unset or shorter than 16 characters - the acknowledge API is off");
    }
    let cookie_secure = web::cookie_secure(env("COOKIE_SECURE"));
    if !cookie_secure {
        tracing::warn!("COOKIE_SECURE=false - passwords and sessions cross the network unencrypted");
    }
    tokio::spawn(notify::run(pool.clone(), config.clone()));
    let app = Arc::new(web::App {
        pool,
        sessions: Default::default(),
        limiter: Default::default(),
        api_key,
        cookie_secure,
        config,
        http: notify::http(),
    });
    let addr = env("BIND_ADDR").unwrap_or_else(|| "0.0.0.0:8090".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(%addr, "gjall listening");
    axum::serve(listener, web::router(app).into_make_service_with_connect_info::<std::net::SocketAddr>())
        .await?;
    Ok(())
}
