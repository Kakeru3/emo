mod gateway;
mod lifecycle_clock;
mod session;
mod sight;
mod status;

fn manual_client() -> azalea::ClientBuilder<azalea::NoState, ()> {
    ordinary_client(false)
}
fn ordinary_client(bounded_decision_pools: bool) -> azalea::ClientBuilder<azalea::NoState, ()> {
    use azalea::app::PluginGroup;
    use azalea::task_pool::{TaskPoolOptions, TaskPoolPlugin};
    let plugins = azalea::DefaultPlugins.build();
    let plugins = if bounded_decision_pools {
        plugins.set(TaskPoolPlugin {
            task_pool_options: TaskPoolOptions {
                min_total_threads: 3,
                max_total_threads: 3,
                ..Default::default()
            },
        })
    } else {
        plugins
    };
    azalea::ClientBuilder::new_without_plugins()
        .add_plugins(plugins)
        .add_plugins(
            azalea::bot::DefaultBotPlugins
                .build()
                .disable::<azalea::auto_respawn::AutoRespawnPlugin>(),
        )
}

use eyre::{Result, WrapErr, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{env, fs, num::NonZeroU16, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

const HELP: &str = "emo-minecraft-probe gateway PORT ACCOUNT\nemo-minecraft-probe status PORT\nemo-minecraft-probe run PORT ACCOUNT\nemo-minecraft-probe verify PORT ACCOUNT RUN_REPORT.json";
const EPSILON: f64 = 1e-6;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Position {
    x: f64,
    y: f64,
    z: f64,
}

impl Position {
    fn new(x: f64, y: f64, z: f64) -> Result<Self> {
        ensure!(
            [x, y, z].iter().all(|v| v.is_finite()),
            "non-finite coordinates"
        );
        Ok(Self { x, y, z })
    }
    fn require_motion(self, after: Self) -> Result<()> {
        let horizontal = (self.x - after.x).hypot(self.z - after.z);
        ensure!(
            horizontal.is_finite() && horizontal >= 0.1,
            "walk moved only {horizontal} horizontal blocks"
        );
        Ok(())
    }
    fn compare(self, actual: Self) -> Result<()> {
        for (axis, expected, observed) in [
            ("x", self.x, actual.x),
            ("y", self.y, actual.y),
            ("z", self.z, actual.z),
        ] {
            ensure!(
                (expected - observed).abs() <= EPSILON,
                "reconnect mismatch on {axis}: expected {expected}, observed {observed}"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Sample {
    before: Position,
    after: Position,
}

#[derive(Debug, Serialize, Deserialize)]
struct Report {
    version: status::Version,
    port: NonZeroU16,
    account: String,
    walk: Sample,
    reconnect: Position,
}

fn validate_account(name: &str) -> Result<&str> {
    ensure!(
        (1..=16).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "account must contain 1 to 16 ASCII letters, digits or underscores"
    );
    Ok(name)
}

fn parse_port(value: &str) -> Result<NonZeroU16> {
    value
        .parse()
        .wrap_err("port must be an integer from 1 to 65535 on 127.0.0.1")
}

// Each session owns its ECS, sockets and offline identity in a fresh process.
async fn child(port: NonZeroU16, account: &str, mode: &str) -> Result<Sample> {
    let mut command = Command::new(env::current_exe()?);
    command
        .args([mode, &port.to_string(), account])
        .kill_on_drop(true)
        .stderr(Stdio::inherit())
        .stdin(Stdio::null());
    let output = timeout(Duration::from_secs(50), command.output())
        .await
        .wrap_err("50-second client process deadline exceeded")??;
    ensure!(
        output.status.success(),
        "session {mode} exited with {}",
        output.status
    );
    serde_json::from_slice(&output.stdout).wrap_err("invalid session output")
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--help"] | ["-h"] => println!("{HELP}"),
        ["_world-clock", port, account] => {
            let port = parse_port(port)?;
            gateway::clock_player::authorize(port.get(), account)?;
            let version = status::read(port).await?;
            ensure!(version.name == "26.3", "clock server version");
            println!("{}", serde_json::to_string(&version)?);
            gateway::clock_player::run(port.get(), account).await?;
        }
        ["_use-effects", port, account] => {
            let port = parse_port(port)?;
            gateway::authorize_effects(port.get(), account)?;
            ensure!(
                status::read(port).await?.name == "26.3",
                "unexpected use-effects version"
            );
            let result = gateway::run(port.get(), account, args[0]).await?;
            println!("{}", serde_json::to_string(&result)?);
        }
        ["_use-route", port, account] => {
            let port = parse_port(port)?;
            gateway::authorize_route(port.get(), account)?;
            let version = status::read(port).await?;
            ensure!(version.name == "26.3", "unexpected use-route version");
            let result = gateway::run(port.get(), account, args[0]).await?;
            println!("{}", serde_json::to_string(&result)?);
        }
        ["status", port] => println!(
            "{}",
            serde_json::to_string(&status::read(parse_port(port)?).await?)?
        ),
        ["_walk" | "_observe", port, account] => {
            let port = parse_port(port)?;
            validate_account(account)?;
            status::read(port).await?;
            let result = session::run(port, account, args[0] == "_walk").await?;
            println!("{}", serde_json::to_string(&result)?);
        }
        [
            "gateway"
            | "_g01-setup"
            | "_g01-walk"
            | "_g01-rejoin"
            | "_home-audit-read"
            | "_home-read"
            | "_home-watch"
            | "_home-left"
            | "_home-middle"
            | "_home-right"
            | "_sight-switch"
            | "_hud-meal"
            | "_hud-read"
            | "_hud-deadline"
            | "_hud-decision"
            | "_hud-continuous"
            | "fixture-hold"
            | "_place"
            | "_drop"
            | "_drop-lost"
            | "_receiver"
            | "_inventory"
            | "_g02-supply"
            | "_g02-take"
            | "_g02-eat"
            | "_g02-drop"
            | "_g02-receive"
            | "_g02-absolute"
            | "_respawn-live"
            | "_resource-break"
            | "_resource-craft"
            | "_resource-interrupt",
            port,
            account,
        ] => {
            let port = parse_port(port)?;
            let account = validate_account(account)?;
            status::read(port).await?;
            let result = gateway::run(port.get(), account, args[0]).await?;
            println!("{}", serde_json::to_string(&result)?);
        }
        ["run", port, account] => {
            let port = parse_port(port)?;
            let account = validate_account(account)?;
            let version = status::read(port).await?;
            let walk = child(port, account, "_walk").await?;
            let reconnect = child(port, account, "_observe").await?.before;
            walk.after.compare(reconnect)?;
            let report = Report {
                version,
                port,
                account: account.into(),
                walk,
                reconnect,
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        ["verify", port, account, file] => {
            let port = parse_port(port)?;
            let account = validate_account(account)?;
            let report: Report = serde_json::from_slice(&fs::read(file)?)?;
            ensure!(
                report.port == port
                    && report.account == account
                    && report.version.protocol == status::PROTOCOL,
                "report port, protocol or account mismatch"
            );
            report.walk.before.require_motion(report.walk.after)?;
            report.walk.after.compare(report.reconnect)?;
            let live = status::read(port).await?;
            ensure!(
                report.version == live,
                "server version differs from the report: recorded {:?}, observed {:?}",
                report.version,
                live
            );
            let actual = child(port, account, "_observe").await?.before;
            report.walk.after.compare(actual)?;
            println!("{}", serde_json::to_string(&actual)?);
        }
        _ => bail!("usage:\n{HELP}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_port_and_offline_account() {
        for port in ["0", "65536", "localhost:25579", ""] {
            assert!(parse_port(port).is_err());
        }
        assert_eq!(parse_port("25579").unwrap().get(), 25579);
        for s in ["", "spaces here", "12345678901234567", "日本", "bad-name"] {
            assert!(validate_account(s).is_err());
        }
        assert!(validate_account("EmoWalk_1").is_ok());
    }
    #[test]
    fn compare_all_three_axes_and_motion() {
        let p = Position::new(0., 0., 0.).unwrap();
        for xyz in [(1., 0., 0.), (0., 1., 0.), (0., 0., 1.)] {
            assert!(
                p.compare(Position::new(xyz.0, xyz.1, xyz.2).unwrap())
                    .is_err()
            );
        }
        p.compare(Position::new(EPSILON, -EPSILON, 0.).unwrap())
            .unwrap();
        assert!(Position::new(f64::NAN, 0., 0.).is_err());
        assert!(Position::new(0., 0., f64::INFINITY).is_err());
        assert!(
            p.require_motion(Position::new(0., 1., 0.).unwrap())
                .is_err()
        );
        assert!(
            p.require_motion(Position::new(0., 1., 0.1).unwrap())
                .is_ok()
        );
    }
}
