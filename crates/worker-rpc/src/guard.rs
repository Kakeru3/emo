//! A local, opt-in start gate. The inference process never needs a PG connection.
use crate::{Result, emit};
use clap::Args;
use postgres::{Client, NoTls};
use serde_json::json;
use std::path::PathBuf;

#[derive(Args)]
pub struct Login {
    /// Absolute PostgreSQL Unix socket directory.
    #[arg(long)]
    pub socket: PathBuf,
    #[arg(long, default_value_t = 5432)]
    pub port: u16,
    #[arg(long)]
    pub database: String,
    #[arg(long)]
    pub login: String,
}

pub struct Binding {
    pub leaf: String,
    pub agent: String,
    pub branch: String,
}

/// Called before binding the listener. Diagnostic callbacks exist only in the
/// Rust acceptance example. Neither SQL nor credentials are accepted by RPC.
pub(crate) async fn admit(
    login: Login,
    binding: Binding,
    probe: impl FnOnce(&mut Client) -> Result<()> + Send + 'static,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        if !login.socket.is_absolute() || login.port == 0 {
            return Err("worker requires an absolute socket directory and nonzero port".into());
        }
        if std::env::vars_os().any(|(name, _)| {
            name.as_encoded_bytes().starts_with(b"PG")
                || name.as_encoded_bytes().ends_with(b"DATABASE_URL")
        }) {
            return Err("worker requires a clean environment without DB settings".into());
        }
        let mut password = String::new();
        std::io::stdin().read_line(&mut password)?;
        let mut db = Client::configure()
            .host_path(&login.socket)
            .port(login.port)
            .dbname(&login.database)
            .user(&login.login)
            .password(password.trim_end_matches(['\r', '\n']))
            .options("-c search_path=pg_catalog")
            .connect_timeout(std::time::Duration::from_secs(5))
            .connect(NoTls)
            .map_err(|_| "worker database authentication failed")?;
        drop(password);
        let ok: Option<bool> = db
            .query_one(
                include_str!("../sql/guard.sql"),
                &[
                    &login.database,
                    &login.login,
                    &binding.leaf,
                    &binding.agent,
                    &binding.branch,
                ],
            )?
            .try_get(0)?;
        if ok != Some(true) {
            return Err("worker role or scope failed ownership guard".into());
        }
        emit(
            json!({"event":"worker_role_verified","pid":std::process::id(),
          "login":login.login,"database":login.database,"leaf":binding.leaf,
          "agent":binding.agent,"branch":binding.branch}),
        );
        probe(&mut db)?;
        db.close()?;
        Ok(())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_worker_rejects_invalid_socket_before_reading_a_password() {
        for (socket, port) in [("127.0.0.1", 5432), ("db", 5432), ("/run/pg", 0)] {
            let login = Login {
                socket: socket.into(),
                port,
                database: "postgres".into(),
                login: "test".into(),
            };
            let binding = Binding {
                leaf: String::new(),
                agent: String::new(),
                branch: String::new(),
            };
            let error = admit(login, binding, |_| panic!("probe reached"))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("absolute socket"));
        }
    }
}
