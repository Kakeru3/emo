//! The private journal is the only source for both rendering and verification.
//! A rejected batch yields no prefix, even if earlier sounds were valid.
mod startup;
pub use startup::{initial, sync};

use super::{Bundle, NAME, SELF_ID, TIMES, host, policy_digest, records, terrain};
use azalea::{
    account::Account, protocol::packets::game::ClientboundGamePacket as P,
    registry::builtin::EntityKind,
};
use eyre::{Result, bail, ensure, eyre};

/// Administrative record for exactly one disconnected window. Keep this
/// handle private. Only the bytes returned by published() are resident input.
pub struct Capture {
    journal: host::Journal,
    links: Links,
    published: Bundle,
}

#[derive(PartialEq)]
struct Links {
    policy: String,
    surface_receipt: usize,
    cues: Vec<Cue>,
}

#[derive(PartialEq)]
struct Cue {
    receipt: usize,
    anchor_receipt: usize,
    game_time: u64,
    public_sequence: Option<usize>,
}

/// Inject already decoded game packets into an independent Azalea App.
pub fn capture(batches: [Vec<P>; 3]) -> Result<Capture> {
    let journal = host::receive(batches)?;
    let (published, links) = project(&journal)?;
    Ok(Capture {
        journal,
        links,
        published,
    })
}

impl Capture {
    pub fn published(&self) -> &Bundle {
        &self.published
    }

    /// Recompute the records and their private links from the sealed journal.
    /// No candidate-supplied ID, digest or reconstructed JSON is trusted.
    pub fn verify(&self, candidate: &Bundle) -> Result<()> {
        let (expected, links) = project(&self.journal)?;
        ensure!(
            links == self.links && expected == self.published && &expected == candidate,
            "observation mismatch"
        );
        Ok(())
    }

    pub fn received(&self) -> usize {
        self.journal.received()
    }

    pub fn sent(&self) -> usize {
        self.journal.sent
    }
}

fn project(journal: &host::Journal) -> Result<(Bundle, Links)> {
    let mut batches = journal.batches()?;
    let (eye, yaw, pitch) = journal.pose()?;
    let (geometry, rest) = startup::check(batches[0])?;
    batches[0] = rest;
    let P::LevelChunkWithLight(chunk) = geometry.packet.as_ref() else {
        bail!("missing geometry")
    };
    let cells = terrain::view(chunk, eye, yaw, pitch)?;
    let mut links = Links {
        policy: policy_digest(),
        surface_receipt: geometry.seq,
        cues: Vec::new(),
    };
    let mut sounds = Vec::new();
    // Track only the ID needed to rule out updates to the observer. No
    // identity, location or data about this player enters records::render.
    let mut other = None;
    for (batch, expected) in batches.into_iter().zip(TIMES) {
        let mut anchor = None;
        for receipt in batch {
            match receipt.packet.as_ref() {
                P::SetTime(t) => {
                    ensure!(
                        anchor.is_none() && t.game_time == expected && t.clock_updates.is_empty(),
                        "unexpected clock"
                    );
                    anchor = Some((receipt.seq, t.game_time));
                }
                P::Sound(original) => {
                    let (anchor_receipt, game_time) =
                        anchor.ok_or_else(|| eyre!("sound before clock"))?;
                    sounds.push((game_time, original.clone()));
                    links.cues.push(Cue {
                        receipt: receipt.seq,
                        anchor_receipt,
                        game_time,
                        public_sequence: None,
                    });
                }
                P::AddEntity(p) => {
                    ensure!(
                        other.is_none()
                            && p.entity_type == EntityKind::Player
                            && p.id.0 > 0
                            && p.id.0 != SELF_ID
                            && p.uuid != Account::offline(NAME).uuid()
                            && !p.uuid.is_nil()
                            && [p.position.x, p.position.y, p.position.z]
                                .into_iter()
                                .all(f64::is_finite),
                        "invalid player"
                    );
                    other = Some(p.id);
                }
                P::RotateHead(p) if other == Some(p.entity_id) => {}
                _ => bail!("unsupported receipt"),
            }
        }
        ensure!(anchor.is_some(), "missing clock");
    }
    let (published, decisions) = records::render(&sounds, &cells)?;
    ensure!(decisions.len() == links.cues.len(), "decision count");
    let mut accepted = 0usize;
    for (cue, sequence) in links.cues.iter_mut().zip(decisions) {
        if let Some(n) = sequence {
            accepted = accepted.checked_add(1).ok_or_else(|| eyre!("cue count"))?;
            ensure!(n == accepted && n <= 64, "cue sequence");
            cue.public_sequence = Some(n);
        }
    }
    ensure!(accepted == published.sounds.len(), "cue coverage");
    Ok((published, links))
}

#[cfg(test)]
mod tests;
