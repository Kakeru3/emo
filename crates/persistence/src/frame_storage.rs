use crate::{Commit, Error, Result, Writer, digest};
use postgres::Transaction;
use std::collections::HashMap;

/// Fixed at the first initialization of a database's emo_store schema.
#[derive(Debug, Clone, Copy, Eq, PartialEq, clap::ValueEnum)]
pub enum FrameStorage {
    Raw,
    AnchoredV1,
}

const WINDOW: usize = 16;
const STRIDE: usize = 32;
const MAX_SPANS: usize = 4096;
// Larger frames keep PostgreSQL's full supported bytea range without building a large index.
const INDEX_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Recipe {
    literals: Vec<u8>,
    starts: Vec<i32>,
    lengths: Vec<i32>,
}
impl Recipe {
    fn literal(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.starts.push(-1 - self.literals.len() as i32);
            self.lengths.push(bytes.len() as i32);
            self.literals.extend_from_slice(bytes);
        }
    }
}

fn recipe(anchor: &[u8], state: &[u8]) -> Option<Recipe> {
    if !(WINDOW..=INDEX_LIMIT).contains(&anchor.len())
        || !(WINDOW..=INDEX_LIMIT).contains(&state.len())
    {
        return None;
    }
    let mut index: HashMap<&[u8], Vec<usize>> = HashMap::new();
    for start in (0..=anchor.len() - WINDOW).step_by(STRIDE) {
        index
            .entry(&anchor[start..start + WINDOW])
            .or_default()
            .push(start);
    }
    let mut result = Recipe::default();
    let (mut pos, mut pending, mut expected) = (0usize, 0, 0usize);
    while pos + WINDOW <= state.len() {
        let Some(matches) = index.get(&state[pos..pos + WINDOW]) else {
            pos += 1;
            continue;
        };
        // Try the nearest entries on either side of the expected source position.
        // This bounds searching even for all-zero data and repeated reference JSON keys.
        let near = matches.partition_point(|&at| at < expected.saturating_add(pos - pending));
        let mut best = (0, 0);
        for &at in &matches[near.saturating_sub(1)..(near + 1).min(matches.len())] {
            let extra = state[pos + WINDOW..]
                .iter()
                .zip(&anchor[at + WINDOW..])
                .take_while(|(x, y)| x == y)
                .count();
            let len = WINDOW + extra;
            if len > best.1 {
                best = (at, len);
            }
        }
        let (at, len) = best;
        result.literal(&state[pending..pos]);
        result.starts.push(at as i32);
        result.lengths.push(len as i32);
        if result.starts.len() >= MAX_SPANS {
            return None;
        }
        pos += len;
        pending = pos;
        expected = at + len;
    }
    result.literal(&state[pending..]);
    (result.literals.len() + 8 * result.starts.len() + 64 < state.len()).then_some(result)
}

pub(super) fn insert(
    tx: &mut Transaction,
    writer: Writer,
    revision: i64,
    commit: &Commit,
) -> Result<()> {
    let agent = writer.scope.agent_id;
    let branch = writer.scope.branch_id;
    let basis = revision - (revision - 1) % 64;
    let mut plan = None;
    if basis != revision && (WINDOW..=INDEX_LIMIT).contains(&commit.state.len()) {
        let row = tx.query_one(
            "SELECT CASE WHEN raw_size <= $4 THEN literal_bytes END,state_digest FROM anchor_frames_v1
            WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
            &[&agent, &branch, &basis, &(INDEX_LIMIT as i32)],
        )?;
        if let Some(bytes) = row.get::<_, Option<&[u8]>>(0) {
            let hash = digest(bytes);
            if row.get::<_, &[u8]>(1) != hash {
                return Err(Error::DigestMismatch);
            }
            plan = recipe(bytes, commit.state).map(|spans| (spans, hash));
        }
    }
    let raw_size = i32::try_from(commit.state.len()).map_err(|_| Error::FrameTooLarge)?;
    let (literals, anchor, hash, starts, lengths) = match &plan {
        Some((spans, hash)) => (
            spans.literals.as_slice(),
            Some(basis),
            Some(hash.as_slice()),
            Some(&spans.starts),
            Some(&spans.lengths),
        ),
        None => (commit.state, None, None, None, None),
    };
    tx.execute("INSERT INTO anchor_frames_v1 (agent_id,branch_id,revision,writer_epoch,commit_id,literal_bytes,
        state_digest,raw_size,anchor_revision,anchor_digest,starts,lengths)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        &[&agent,&branch,&revision,&writer.epoch,&commit.id,&literals,&commit.digest.as_slice(),
          &raw_size,&anchor,&hash,&starts,&lengths])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_spans_preserve_insertions_removals_and_reordered_sections() {
        let basis: Vec<_> = (0..16384)
            .map(|i| ((i * 17 + i / 127) % 256) as u8)
            .collect();
        let mut state = basis[955..4900].to_vec();
        state.extend([255, 0, 2, 5]);
        state.extend(&basis[..2666]);
        state.extend(&basis[11500..]);
        let r = recipe(&basis, &state).unwrap();
        let mut actual = Vec::new();
        for (p, n) in r.starts.into_iter().zip(r.lengths) {
            let (src, start) = if p < 0 {
                (&r.literals, (-1 - p) as usize)
            } else {
                (&basis, p as usize)
            };
            actual.extend_from_slice(&src[start..start + n as usize]);
        }
        assert_eq!(actual, state);
        assert!(recipe(&basis, b"").is_none());
        assert!(recipe(&basis, &[1; 17]).is_none());
    }
}
