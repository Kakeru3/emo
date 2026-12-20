//! Cross-check the inputs to Store, Run and Repository. Each uses a separate
//! connection to the same quiescent DB. This is not one SQL transaction.
use crate::{MAX_ARCHIVE, MAX_ORIGINAL, Prefix, local::Connection};
use emo_workspace_core::{Result, repository::Repository};
use persistence::{Frame, Scope, Store};
use postgres::{Client, NoTls, Row};
use reference_run::Run;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Branch {
    Original,
    Workspace,
}

#[derive(PartialEq, Eq)]
struct Marker {
    head: i64,
    fence: i64,
    revision: i64,
    writer: i64,
    commit: String,
    digest: Vec<u8>,
    input: Option<String>,
    message: Option<String>,
    sizes: [Option<i32>; 5],
    // PostgreSQL's record representation of the remaining metadata and
    // payload digests. Compare only on the same session, never export it.
    bindings: String,
}

impl Marker {
    fn read(r: Row) -> Result<Self> {
        Ok(Self {
            head: r.try_get("head")?,
            fence: r.try_get("fence")?,
            revision: r.try_get("revision")?,
            writer: r.try_get("writer_epoch")?,
            commit: r.try_get("commit_id")?,
            digest: r.try_get("state_digest")?,
            input: r.try_get("record_id")?,
            message: r.try_get("message_id")?,
            sizes: [
                r.try_get("state_size")?,
                r.try_get("input_size")?,
                r.try_get("outbound_size")?,
                r.try_get("dispatch_size")?,
                r.try_get("world_size")?,
            ],
            bindings: r.try_get("bindings")?,
        })
    }

    fn validate(
        &self,
        branch: Branch,
        end: i64,
        revision: i64,
        previous_writer: i64,
    ) -> Result<usize> {
        let origin = branch == Branch::Original;
        let input = origin && revision > 1;
        let selected = origin && revision % 2 == 0;
        let settled = selected && revision < end;
        let [state, journal, outbound, dispatch, world] = self.sizes;
        if self.revision != revision
            || self.head < end
            || !(1..=self.fence).contains(&self.writer)
            || self.writer < previous_writer
            || (selected && self.writer == previous_writer)
            || (origin && revision == 1 && self.commit != "reference.init")
            || (!origin && self.commit != format!("workspace.{revision}"))
            || self.digest.len() != 32
            || self.input.is_some() != input
            || journal.is_some() != input
            || self.message.is_some() != selected
            || outbound.is_some() != selected
            || world.is_some() != settled
            || (settled && dispatch.is_none())
            || self
                .sizes
                .iter()
                .flatten()
                .any(|&n| n < 1 || n as usize > MAX_ORIGINAL)
        {
            return Err("invalid frame, linkage or length".into());
        }
        Ok(state.ok_or("missing state")? as usize)
    }

    fn matches(&self, f: &Frame) -> bool {
        self.writer == f.writer_epoch
            && self.revision == f.revision
            && self.commit == f.commit_id
            && self.digest == f.digest
            && self.sizes[0] == i32::try_from(f.state.len()).ok()
            && self.input.iter().eq(f.inputs.iter())
            && self.message.iter().eq(f.message_ids.iter())
    }
}

fn markers(db: &mut Client, s: Scope<'_>, end: i64) -> Result<Vec<Marker>> {
    db.query(
        include_str!("index.sql"),
        &[&s.agent_id, &s.branch_id, &end],
    )?
    .into_iter()
    .map(Marker::read)
    .collect()
}

struct Checkpoint {
    agent: String,
    branch: String,
    end: i64,
    markers: Vec<Marker>,
}

fn authorize(db: &mut Client, c: &Connection) -> Result<()> {
    c.check()?;
    let authorized: bool = db
        .query_one(include_str!("reader.sql"), &[&c.reader, &c.db])?
        .try_get(0)?;
    if !authorized {
        return Err("not a private raw store with a restricted reader".into());
    }
    let ordinary: bool = db
        .query_one(
            "SELECT NOT EXISTS (SELECT FROM emo_store.core_frames WHERE commit_id='research.init')
             AND NOT EXISTS (SELECT FROM emo_store.input_journal WHERE world_id='research-life')",
            &[],
        )?
        .try_get(0)?;
    if !ordinary {
        return Err("research DB excluded".into());
    }
    Ok(())
}

pub struct Reader<'a> {
    connection: &'a Connection,
    pub db: Client,
    store: Store,
    remaining: usize,
    before: Vec<Checkpoint>,
}

impl<'a> Reader<'a> {
    pub fn connect(c: &'a Connection) -> Result<Self> {
        let mut db = Client::connect(&c.params(), NoTls)?;
        db.batch_execute("SET search_path TO pg_catalog")?;
        authorize(&mut db, c)?;
        Ok(Self {
            connection: c,
            db,
            store: Store::connect(&c.params())?,
            remaining: MAX_ARCHIVE,
            before: Vec::new(),
        })
    }

    pub fn run(&self) -> Result<Run> {
        Run::connect(&self.connection.params())
    }

    pub fn repository(&self) -> Result<Repository> {
        Repository::connect(&self.connection.params())
    }

    pub fn frames(&mut self, p: Prefix<'_>, kind: Branch) -> Result<Vec<Frame>> {
        let s = p.scope;
        let end = i64::try_from(p.through)?;
        let index = markers(&mut self.db, s, end)?;
        if index.len() != usize::try_from(end)? {
            return Err("missing or duplicate revision".into());
        }
        // Check cardinalities and byte lengths *before* invoking the existing
        // readers, which can fetch an entire bytea or array in a single call.
        let mut writer = 0;
        for (revision, marker) in (1..=end).zip(&index) {
            let bytes = marker.validate(kind, end, revision, writer)?;
            self.remaining = self
                .remaining
                .checked_sub(bytes)
                .ok_or("states exceed archive limit")?;
            writer = marker.writer;
        }

        let mut frames = Vec::with_capacity(index.len());
        for marker in &index {
            let frame = self
                .store
                .frame(s, Some(marker.revision))?
                .ok_or("missing saved frame")?;
            if !marker.matches(&frame) {
                return Err("saved frame differs from metadata".into());
            }
            frames.push(frame);
        }
        self.before.push(Checkpoint {
            agent: s.agent_id.into(),
            branch: s.branch_id.into(),
            end,
            markers: index,
        });
        Ok(frames)
    }

    pub fn finish(mut self) -> Result<()> {
        for check in self.before {
            let scope = Scope {
                agent_id: &check.agent,
                branch_id: &check.branch,
            };
            if markers(&mut self.db, scope, check.end)? != check.markers {
                return Err("heads, stored bytes or evidence changed".into());
            }
        }
        authorize(&mut self.db, self.connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_rejects_wrong_origins_excess_bytes_and_nonempty_derivations() {
        let mut row = Marker {
            head: 5,
            fence: 3,
            revision: 1,
            writer: 1,
            commit: "reference.init".into(),
            digest: vec![0; 32],
            input: None,
            message: None,
            sizes: [Some(MAX_ORIGINAL as i32), None, None, None, None],
            bindings: String::new(),
        };
        assert_eq!(
            row.validate(Branch::Original, 5, 1, 0).unwrap(),
            MAX_ORIGINAL
        );
        assert!(row.validate(Branch::Original, 6, 1, 0).is_err());
        row.commit = "research.init".into();
        assert!(row.validate(Branch::Original, 5, 1, 0).is_err());
        row.commit = "workspace.1".into();
        assert!(row.validate(Branch::Workspace, 5, 1, 0).is_ok());
        row.sizes[0] = Some(MAX_ORIGINAL as i32 + 1);
        assert!(row.validate(Branch::Workspace, 5, 1, 0).is_err());
        row.sizes[0] = Some(32);
        row.input = Some("scene.x".into());
        row.sizes[1] = Some(3);
        assert!(row.validate(Branch::Workspace, 5, 1, 0).is_err());
    }

    #[test]
    fn a_terminal_selection_needs_no_world_receipt_even_if_dispatch_was_later_confirmed() {
        let mut row = Marker {
            head: 5,
            fence: 3,
            revision: 2,
            writer: 2,
            commit: "select.x".into(),
            digest: vec![0; 32],
            input: Some("scene.x".into()),
            message: Some("action.x".into()),
            sizes: [Some(123), Some(20), Some(42), None, None],
            bindings: String::new(),
        };
        assert!(row.validate(Branch::Original, 2, 2, 1).is_ok());
        row.sizes[3] = Some(100);
        assert!(row.validate(Branch::Original, 2, 2, 1).is_ok());
        assert!(row.validate(Branch::Original, 3, 2, 1).is_err());
        row.sizes[4] = Some(100);
        assert!(row.validate(Branch::Original, 3, 2, 1).is_ok());
        assert!(row.validate(Branch::Original, 2, 2, 1).is_err());
        row.sizes[3] = Some(MAX_ORIGINAL as i32 + 1);
        assert!(row.validate(Branch::Original, 3, 2, 1).is_err());
    }
}
