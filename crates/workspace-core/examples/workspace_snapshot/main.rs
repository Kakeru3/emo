//! Read a quiescent, private reference DB. The observer does not get DB credentials.
mod local;
mod reader;
mod replay;
mod wire;

use clap::Parser;
use emo_workspace_core::Result;
use persistence::Scope;
use std::{path::PathBuf, process::ExitCode};

const MAX_THROUGH: u64 = 16;
const MAX_ORIGINAL: usize = 1024 * 1024;
const MAX_ARCHIVE: usize = 8 * MAX_ORIGINAL;

#[derive(Parser)]
#[command(
    name = "workspace_snapshot",
    about = "Verify and save a synthetic Workspace history"
)]
struct Args {
    #[arg(long)]
    agent: String,
    #[arg(long)]
    branch: String,
    #[arg(long)]
    through: u64,
    #[arg(long, num_args = 3, value_names = ["AGENT", "BRANCH", "FIRST"])]
    fit: Vec<String>,
    #[arg(long, num_args = 3, value_names = ["AGENT", "BRANCH", "FIRST"])]
    heldout: Vec<String>,
    #[arg(long)]
    out: PathBuf,
}

#[derive(Clone, Copy)]
struct Prefix<'a> {
    scope: Scope<'a>,
    through: u64,
}

fn valid_id(text: &str) -> bool {
    (1..=100).contains(&text.len())
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

impl Args {
    fn prefixes(&self) -> Result<Vec<Prefix<'_>>> {
        let mut list = vec![Prefix {
            scope: Scope {
                agent_id: &self.agent,
                branch_id: &self.branch,
            },
            through: self.through,
        }];
        if !self.fit.is_empty() || !self.heldout.is_empty() {
            for sample in [&self.fit, &self.heldout] {
                let [agent, branch, first] = sample.as_slice() else {
                    return Err("expected both calibration prefixes".into());
                };
                let first = first.parse::<u64>()?;
                // A calibration triplet starts on a selection and includes the next scene.
                if !(2..=MAX_THROUGH - 2).contains(&first) || !first.is_multiple_of(2) {
                    return Err("invalid first selection".into());
                }
                if list
                    .iter()
                    .any(|p| p.scope.agent_id == agent && p.scope.branch_id == branch)
                {
                    return Err("overlapping scopes".into());
                }
                list.push(Prefix {
                    scope: Scope {
                        agent_id: agent,
                        branch_id: branch,
                    },
                    through: first + 2,
                });
            }
        }
        for p in &list {
            if !valid_id(p.scope.agent_id)
                || !valid_id(p.scope.branch_id)
                || !(1..=MAX_THROUGH).contains(&p.through)
            {
                return Err("invalid source prefix".into());
            }
        }
        Ok(list)
    }
}

// Only stage labels leave this process. Errors below may include data, local paths,
// role names or a server message.
fn export(args: Args) -> std::result::Result<(), &'static str> {
    let selection = args
        .prefixes()
        .map_err(|_| "対象・版・校正対を確認してください")?;
    let output =
        local::Destination::new(&args.out).map_err(|_| "私有領域の新規出力先が必要です")?;
    let connection =
        local::Connection::from_env().map_err(|_| "専用 socket と読取設定を確認してください")?;
    let mut reader = reader::Reader::connect(&connection)
        .map_err(|_| "専用 DB・版・読取権限を確認してください")?;
    let archive = replay::capture(&mut reader, &selection)
        .map_err(|_| "原版・校正・派生三条件の取得または照合に失敗しました")?;
    let (bytes, summary) = archive.encode().map_err(|_| "資料が上限を超えています")?;
    reader
        .finish()
        .map_err(|_| "取得中の DB の変化または再照合の失敗を検出しました")?;
    output
        .publish(&bytes)
        .map_err(|_| "検査済み資料を新規保存できませんでした")?;
    println!("{summary}");
    Ok(())
}

fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => e.exit(),
        Err(_) => {
            eprintln!("workspace_snapshot --help で引数を確認してください");
            return ExitCode::FAILURE;
        }
    };
    match export(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(stage) => {
            eprintln!("workspace_snapshot: {stage}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(through: &str, extra: &[&str]) -> bool {
        let args = [
            "workspace_snapshot",
            "--agent",
            "a",
            "--branch",
            "b",
            "--through",
            through,
            "--out",
            "/private/export",
        ];
        Args::try_parse_from(args.into_iter().chain(extra.iter().copied()))
            .is_ok_and(|a| a.prefixes().is_ok())
    }

    #[test]
    fn limit_is_a_prefix_and_identifiers_follow_the_producer() {
        assert!(request("1", &[]));
        assert!(request("16", &[]));
        assert!(!request("0", &[]));
        assert!(!request("17", &[]));
        assert!(!request("3", &["--branch", "another"]));
        assert!(valid_id(&"a".repeat(100)));
        assert!(valid_id("1_.:-"));
        for bad in ["", ".x", "a/b", "x ", "名前", &"a".repeat(101)] {
            assert!(!valid_id(bad));
        }
    }

    #[test]
    fn calibration_requires_two_distinct_complete_prefixes() {
        assert!(request(
            "2",
            &["--fit", "a", "c", "14", "--heldout", "d", "b", "2"]
        ));
        assert!(!request("2", &["--fit", "a", "c", "14"]));
        for (agent, branch, first) in [
            ("a", "b", "2"),
            ("d", "b", "2"),
            ("f", "b", "3"),
            ("f", "b", "16"),
            ("f", "b", "18446744073709551615"),
        ] {
            assert!(!request(
                "2",
                &["--fit", agent, branch, first, "--heldout", "d", "b", "2"]
            ));
        }
    }
}
