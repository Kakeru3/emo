//! The paired control has one existing ordinary player and one joining player.
//! The v1 single-player admission rule is applied to each disjoint projection.
use super::*;
use std::os::unix::fs::MetadataExt;

pub(super) fn current(process: &Process, pinned: &File) -> Result<()> {
    let root = PathBuf::from(format!("/proc/{}", process.pid));
    let stat = fs::read_to_string(root.join("stat"))?;
    let fields = stat
        .rsplit_once(')')
        .ok_or_else(|| eyre!("process stat"))?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    let image = fs::metadata(root.join("exe"))?;
    let expected = pinned.metadata()?;
    ensure!(
        fields.len() >= 20
            && !matches!(fields[0], "X" | "Z")
            && fields[1].parse::<u32>()? == process.parent
            && fields[19] == process.start
            && fs::metadata(&root)?.uid() == process.uid
            && (image.dev(), image.ino()) == (expected.dev(), expected.ino()),
        "process or launch image changed"
    );
    Ok(())
}

pub(crate) fn validate(
    sockets: &Sockets,
    server: u32,
    port: u16,
    other: Option<u32>,
    actor: Option<u32>,
) -> Result<(u64, String)> {
    let (Some(wait), Some(active)) = (other, actor) else {
        return sockets.validate(server, port, actor.or(other));
    };
    ensure!(
        wait != active
            && sockets.rows.len() == 5
            && sockets
                .rows
                .iter()
                .map(|r| r.inode)
                .collect::<BTreeSet<_>>()
                .len()
                == 5,
        "paired endpoint count"
    );
    let project = |pid: u32| -> Result<(u64, String)> {
        let client = sockets
            .rows
            .iter()
            .find(|s| s.owner == Some(pid) && s.state == "01")
            .ok_or_else(|| eyre!("participant socket"))?;
        let mut own = sockets.clone();
        own.rows.retain(|s| {
            s.owner == Some(pid)
                || s.state == "0A"
                || (s.owner == Some(server) && s.remote == client.local)
        });
        own.validate(server, port, Some(pid))
    };
    let (first, waiting) = project(wait)?;
    let (second, peer) = project(active)?;
    ensure!(first == second && waiting != peer, "paired Java identity");
    Ok((second, peer))
}

pub(super) fn capture(
    server: u32,
    port: u16,
    waiting: Option<&AttemptStart>,
    actor: Option<u32>,
) -> Result<Sockets> {
    let Some(wait) = waiting else {
        return Sockets::read(server, port, actor);
    };
    let watch = wait.process.pid;
    let result = if let Some(active) = actor {
        // Both /proc snapshots must contain the same server-side sockets.
        let together = Sockets::scan(server, port, Some(watch))?;
        let mut measured = Sockets::scan(server, port, Some(active))?;
        ensure!(
            together.rows.len() == 4
                && measured.rows.len() == 4
                && together
                    .rows
                    .iter()
                    .filter(|r| r.owner == Some(server))
                    .all(|r| measured.rows.contains(r)),
            "changing paired endpoints"
        );
        let row = together
            .rows
            .iter()
            .find(|r| r.owner == Some(watch))
            .ok_or_else(|| eyre!("missing wait endpoint"))?;
        measured.rows.push(row.clone());
        measured
    } else {
        Sockets::read(server, port, Some(watch))?
    };
    validate(&result, server, port, Some(watch), actor)?;
    ensure!(
        wait.connected.rows.iter().all(|s| result.rows.contains(s)),
        "changed waiting participant"
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::use_effects::machine::Socket;

    fn socket(owner: u32, inode: u64, local: &str, remote: &str, state: &str) -> Socket {
        Socket {
            family: "tcp".into(),
            owner: Some(owner),
            inode,
            local: local.into(),
            remote: remote.into(),
            state: state.into(),
        }
    }

    #[test]
    fn distinct_players_require_both_ends_on_the_same_listener() {
        let (listener, wait, active) = ("0100007F:1234", "0100007F:0021", "0100007F:0022");
        let s = Sockets {
            stamp_ms: 1,
            rows: vec![
                socket(7, 1, listener, "00000000:0000", "0A"),
                socket(7, 3, listener, wait, "01"),
                socket(8, 4, wait, listener, "01"),
                socket(7, 5, listener, active, "01"),
                socket(9, 6, active, listener, "01"),
            ],
        };
        let paired = |s: &Sockets| validate(s, 7, 0x1234, Some(8), Some(9));
        assert_eq!(paired(&s).unwrap(), (1, "127.0.0.1:34".to_owned()));
        assert!(validate(&s, 7, 0x1234, None, Some(9)).is_err());
        assert!(validate(&s, 7, 0x1234, Some(8), Some(8)).is_err());
        let mut before = s.clone();
        before.rows.truncate(3);
        assert_eq!(
            validate(&before, 7, 0x1234, Some(8), None).unwrap(),
            (1, "127.0.0.1:33".to_owned())
        );
        for index in 0..5 {
            let mut cut = s.clone();
            cut.rows.remove(index);
            assert!(paired(&cut).is_err());
            let mut foreign = s.clone();
            foreign.rows[index].owner = Some(10);
            assert!(paired(&foreign).is_err());
            let mut duplicate = s.clone();
            duplicate.rows[index].inode = duplicate.rows[(index + 1) % 5].inode;
            assert!(paired(&duplicate).is_err());
        }
        let mut confused = s.clone();
        confused.rows[4].local = wait.into();
        assert!(paired(&confused).is_err());
        confused.rows[3].remote = wait.into();
        assert!(paired(&confused).is_err());
        let mut extra = s;
        extra
            .rows
            .push(socket(7, 8, listener, "0100007F:0023", "01"));
        assert!(paired(&extra).is_err());
    }
}
