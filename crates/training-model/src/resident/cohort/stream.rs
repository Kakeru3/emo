//! Linear, non-deserializable streams. Restoration accepts a pinned
//! description of progress and reconstructs the complete state.
use super::{
    Entry, GENERATION, Registry, Result, SOFTWARE, Sample,
    audit::Outcome,
    contract::{Purpose, Ticket},
    decode, encode,
    forecast::Issued,
    hash,
    input::History,
    sha,
    world::World,
};
use emo_training_data::{Action, Forecast, HORIZONS, Row, Teacher};
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Clone, Copy, Default, Serialize, Debug, PartialEq, Eq)]
pub(super) struct Usage {
    pub initialized: u64,
    pub steps: u64,
    pub lookahead: u64,
    pub observed: u64,
    pub labeled: u64,
    pub projected: u64,
    pub gradient_steps: u64,
    pub issued: u64,
    pub reversed: u64,
    pub branches: u64,
    pub branch_reads: u64,
    pub normalization_training: u64,
    pub scoring: u64,
    pub reservations_opened: u64,
}
thread_local! {
    static USAGE:Cell<Usage>=Cell::default();
}
pub(super) fn count(f: impl FnOnce(&mut Usage)) {
    let mut u = usage();
    f(&mut u);
    USAGE.set(u);
}
pub(super) fn usage() -> Usage {
    USAGE.get()
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Progress {
    id: String,
    generation: String,
    version: u8,
    scope: String,
    method: String,
    role: Purpose,
    registry: String,
    parent: Entry,
    tick: u64,
    sim_ms: u64,
    limit: u64,
    ahead: Vec<u64>,
    chain: String,
    state: String,
    consumed: Option<(u64, String)>,
    binding: String,
}

fn positions(ticket: &Ticket, t: u64) -> Vec<u64> {
    if !ticket.purpose().labeled() {
        return Vec::new();
    }
    HORIZONS.map(|h| ticket.id().ticks.min(t + h)).to_vec()
}
fn proper_digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|v| {
        v.len() == 64
            && v.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}
impl Progress {
    fn expected(
        ticket: &Ticket,
        tick: u64,
        chain: String,
        state: String,
        consumed: Option<(u64, String)>,
    ) -> Result<Self> {
        if tick > ticket.limit() || !proper_digest(&chain) || !proper_digest(&state) {
            return Err("position or fingerprint".into());
        }
        // The normal-state digest deliberately compares across roles. Tie
        // progress to its own grant separately, before opening any world.
        let domain = match (ticket.purpose(), tick, consumed.as_ref()) {
            (Purpose::Survey, _, None) => "cohort.progress.v1.survey",
            (Purpose::Observe, _, None) => "cohort.progress.v1.observe",
            (Purpose::Forecast, 1197, Some((1197, issue))) if proper_digest(issue) => {
                "cohort.progress.v1.forecast"
            }
            _ => return Err("unexpected checkpoint authority".into()),
        };
        let binding = hash(&(domain, ticket, tick, &chain, &state, &consumed))?;
        Ok(Self {
            id: format!("normal-{}-{tick}", ticket.id().id),
            generation: GENERATION.into(),
            version: 1,
            scope: SOFTWARE.into(),
            method: "reconstruct-normal".into(),
            role: ticket.purpose(),
            registry: ticket.pin().into(),
            parent: ticket.id().clone(),
            tick,
            sim_ms: tick * 100,
            limit: ticket.limit(),
            ahead: positions(ticket, tick),
            chain,
            state,
            consumed,
            binding,
        })
    }
    fn read(
        ticket: &Ticket,
        raw: &[u8],
        expected: &str,
        consumed: Option<(u64, String)>,
    ) -> Result<Self> {
        super::bounded(raw)?;
        if sha(raw) != expected {
            return Err("missing or different checkpoint".into());
        }
        let data: Self = decode(raw)?;
        if data
            != Self::expected(
                ticket,
                data.tick,
                data.chain.clone(),
                data.state.clone(),
                consumed,
            )?
        {
            return Err("checkpoint identity".into());
        }
        Ok(data)
    }
}

pub(super) struct Cursor {
    ticket: Ticket,
    world: World,
    past: History,
    ahead: Vec<World>,
    failed: bool,
    last_branch: Option<(u64, String)>,
}

pub(super) struct Request {
    tick: u64,
    action: Action,
}
impl Request {
    pub(super) fn apply(self, origin: u64) -> Result<Action> {
        if self.tick != origin + 1 {
            return Err("late action".into());
        }
        Ok(self.action)
    }
}

impl Cursor {
    pub(super) fn open(ticket: Ticket) -> Result<Self> {
        let world = World::new(&ticket)?;
        let id = ticket.id();
        let chain = hash(&(
            GENERATION,
            id.kind,
            id.history,
            id.seed,
            hash(&id.rule.ok_or("missing rule")?)?,
        ))?;
        let mut ahead = Vec::new();
        for to in positions(&ticket, 0) {
            count(|u| u.lookahead += 1);
            let mut future = World::new(&ticket)?;
            for _ in 0..to {
                future.step()?;
            }
            ahead.push(future);
        }
        Ok(Self {
            ticket,
            world,
            past: History::new(chain),
            ahead,
            failed: false,
            last_branch: None,
        })
    }
    fn healthy(&self) -> Result<()> {
        if self.failed {
            return Err("discard incomplete transition".into());
        }
        Ok(())
    }
    pub(super) fn tick(&self) -> u64 {
        self.world.tick()
    }
    pub(super) fn state(&self) -> Result<String> {
        self.healthy()?;
        hash(&(
            self.ticket.pin(),
            self.ticket.id(),
            &self.world,
            &self.past,
            &self.ahead,
        ))
    }
    fn checkpoint(&self) -> Result<(Vec<u8>, String)> {
        let tick = self.tick();
        let data = Progress::expected(
            &self.ticket,
            tick,
            self.past.chain().into(),
            self.state()?,
            self.last_branch.clone(),
        )?;
        if !self
            .ahead
            .iter()
            .map(World::tick)
            .eq(data.ahead.iter().copied())
        {
            return Err("incorrect horizon position".into());
        }
        let raw = encode(&data)?;
        let pin = sha(&raw);
        Ok((raw, pin))
    }
    fn restore(ticket: Ticket, raw: &[u8], pin: &str) -> Result<Self> {
        let p = Progress::read(&ticket, raw, pin, None)?;
        let mut stream = Self::open(ticket)?;
        for _ in 0..p.tick {
            stream.advance(|_, _| Ok(()))?;
        }
        if stream.checkpoint()?.0 != raw {
            return Err("world or observation history mismatch".into());
        }
        Ok(stream)
    }
    // The callback has no access to a future, and runs before this
    // observation is appended to History.
    pub(super) fn advance<T>(
        &mut self,
        read: impl FnOnce(&History, &Sample) -> Result<T>,
    ) -> Result<Option<(Sample, Option<Row>, T)>> {
        self.healthy()?;
        let t = self.tick() + 1;
        if t > self.ticket.limit() {
            return Ok(None);
        }
        self.failed = true;
        let sample = self.past.sample(t, self.world.step()?)?;
        let value = read(&self.past, &sample)?;
        self.past.observe(&sample);
        let row = if self.ticket.purpose().labeled() {
            let mut future = HORIZONS.map(|offset_ticks| Forecast {
                offset_ticks,
                observed: None,
            });
            for (world, target) in self.ahead.iter_mut().zip(&mut future) {
                let endpoint = t + target.offset_ticks;
                if endpoint <= self.ticket.id().ticks {
                    target.observed = Some(Teacher::from(world.step()?.obs));
                }
                if world.tick() != endpoint.min(self.ticket.id().ticks) {
                    return Err("future skew".into());
                }
            }
            count(|u| u.labeled += 1);
            Some(Row {
                tick: t,
                sim_ms: t * 100,
                mid_update: t.is_multiple_of(10),
                slow_update: t.is_multiple_of(600),
                input: sample.obs.clone(),
                future,
            })
        } else {
            count(|u| u.observed += 1);
            None
        };
        self.failed = false;
        Ok(Some((sample, row, value)))
    }
    pub(super) fn save_forecast(&self) -> Result<(Vec<u8>, String)> {
        if self.ticket.purpose() != Purpose::Forecast
            || self.tick() != 1197
            || self.last_branch.as_ref().map(|issue| issue.0) != Some(1197)
        {
            return Err("not the agreed origin".into());
        }
        self.checkpoint()
    }
    pub(super) fn replay(
        registry: &Registry,
        entry: &Entry,
        raw: &[u8],
        pin: &str,
        issued: &str,
    ) -> Result<(Self, String)> {
        let grant = registry.issue(entry, Purpose::Forecast)?;
        if !proper_digest(issued) {
            return Err("missing issuance evidence".into());
        }
        let p = Progress::read(&grant, raw, pin, Some((1197, issued.into())))?;
        if p.tick != 1197 {
            return Err("wrong replay anchor".into());
        }
        // Rebuild both worlds independently. No live forecast authority is
        // returned from this route.
        let mut rebuilt = Self::open(grant)?;
        for _ in 0..1197 {
            rebuilt.advance(|_, _| Ok(()))?;
        }
        rebuilt.last_branch = p.consumed;
        if rebuilt.checkpoint()?.0 != raw {
            return Err("replay differs from checkpoint".into());
        }
        Ok((
            Self::open(registry.issue(entry, Purpose::Replay)?)?,
            rebuilt.state()?,
        ))
    }
    fn branch(&self, a: Action) -> Result<Vec<Sample>> {
        let t = self.tick();
        let mut world = self.world.clone();
        let mut past = self.past.fork(t, a)?;
        let request = Request {
            tick: t + 1,
            action: a,
        };
        count(|u| u.branches += 1);
        let first = world.start_branch(request)?;
        let mut result = Vec::with_capacity(10);
        let mut previous = Some(first);
        for offset in 1..=10 {
            let record = match previous.take() {
                Some(first) => first,
                None => world.step()?,
            };
            let sample = past.sample(t + offset, record)?;
            past.observe(&sample);
            result.push(sample);
            count(|u| u.branch_reads += 1);
        }
        Ok(result)
    }
    pub(super) fn eligible(&self) -> Result<()> {
        self.healthy()?;
        let t = self.tick();
        if self.ticket.purpose() != Purpose::Forecast
            || self.last_branch.as_ref().map_or(1191, |last| last.0 + 1) != t
            || t > 1202
        {
            return Err("branch role, order or reuse".into());
        }
        Ok(())
    }
    pub(super) fn consume(&mut self, issued: Issued) -> Result<Outcome> {
        self.eligible()?;
        let t = self.tick();
        let ([a, b], digest) =
            issued.consume(&self.ticket, t, &self.state()?, self.past.chain())?;
        self.failed = true;
        let branches = [self.branch(a)?, self.branch(b)?];
        self.last_branch = Some((t, digest));
        self.failed = false;
        Ok(Outcome { tick: t, branches })
    }
}

/// Canonical Train observations with the five ordinary future teachers.
pub struct Rows(Cursor);
/// An independent Train observation stream that never opens a lookahead.
pub struct Observations(Cursor);

impl Registry {
    pub fn rows(&self, id: &Entry) -> Result<Rows> {
        Cursor::open(self.issue(id, Purpose::Survey)?).map(Rows)
    }
    pub fn observations(&self, id: &Entry) -> Result<Observations> {
        Cursor::open(self.issue(id, Purpose::Observe)?).map(Observations)
    }
    pub fn restore_rows(&self, id: &Entry, raw: &[u8], expected: &str) -> Result<Rows> {
        Cursor::restore(self.issue(id, Purpose::Survey)?, raw, expected).map(Rows)
    }
    pub fn restore_observations(
        &self,
        id: &Entry,
        raw: &[u8],
        expected: &str,
    ) -> Result<Observations> {
        Cursor::restore(self.issue(id, Purpose::Observe)?, raw, expected).map(Observations)
    }
}
impl Rows {
    pub fn read(&mut self) -> Result<Option<(Sample, Row)>> {
        let Some((s, row, ())) = self.0.advance(|_, _| Ok(()))? else {
            return Ok(None);
        };
        Ok(Some((s, row.ok_or("teacher stream")?)))
    }
    pub fn checkpoint(&self) -> Result<(Vec<u8>, String)> {
        self.0.checkpoint()
    }
}
impl Observations {
    pub fn read(&mut self) -> Result<Option<Sample>> {
        Ok(self.0.advance(|_, _| Ok(()))?.map(|(s, _, ())| s))
    }
    pub fn checkpoint(&self) -> Result<(Vec<u8>, String)> {
        self.0.checkpoint()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::registry;
    use super::*;
    use emo_training_data::Kind;

    #[test]
    fn consumed_1197_checkpoint_has_no_second_branch_or_public_restore() {
        // Test-only spent marker. No branch is issued from this fixture.
        let r = registry();
        let e = r.entry(Kind::Long, 5).unwrap();
        let mut original = Cursor::open(r.issue(e, Purpose::Forecast).unwrap()).unwrap();
        for _ in 0..1197 {
            original.advance(|_, _| Ok(())).unwrap();
        }
        let previous = original.state().unwrap();
        let issued = sha(b"spent test record");
        original.last_branch = Some((1196, sha(b"earlier")));
        original.eligible().unwrap();
        assert!(original.save_forecast().is_err());
        original.last_branch = Some((1197, issued.clone()));
        assert!(original.eligible().is_err());
        let (bytes, pin) = original.save_forecast().unwrap();
        let before = usage();
        assert!(r.restore_observations(e, &bytes, &pin).is_err());
        assert!(r.restore_rows(e, &bytes, &pin).is_err());
        for lost in ["", sha(b"other issue").as_str()] {
            assert!(Cursor::replay(&r, e, &bytes, &pin, lost).is_err());
        }
        assert!(Cursor::replay(&r, e, &bytes, "", &issued).is_err());

        // Recompute the outer digest over an otherwise well-formed
        // observation checkpoint, retaining the original inner binding.
        let mut retagged: Progress = decode(&bytes).unwrap();
        retagged.role = Purpose::Observe;
        retagged.limit = e.ticks;
        retagged.consumed = None;
        let changed = encode(&retagged).unwrap();
        assert!(r.restore_observations(e, &changed, &sha(&changed)).is_err());

        // Check that the binding is the only remaining discrepancy.
        let observation = Progress::expected(
            &r.issue(e, Purpose::Observe).unwrap(),
            1197,
            retagged.chain.clone(),
            retagged.state.clone(),
            None,
        )
        .unwrap();
        assert_ne!(retagged.binding, observation.binding);
        retagged.binding.clone_from(&observation.binding);
        assert_eq!(retagged, observation);

        // Even a matching replacement for the spent receipt must agree
        // with the binding established at the original prediction.
        let mut other: Progress = decode(&bytes).unwrap();
        let replaced = sha(b"replacement receipt");
        other.consumed = Some((1197, replaced.clone()));
        let changed = encode(&other).unwrap();
        assert!(Cursor::replay(&r, e, &changed, &sha(&changed), &replaced).is_err());
        assert_eq!(usage(), before);
        let (mut replay, restored) = Cursor::replay(&r, e, &bytes, &pin, &issued).unwrap();
        assert_eq!(restored, previous);
        for _ in 0..1197 {
            replay.advance(|_, _| Ok(())).unwrap();
        }
        assert!(replay.eligible().is_err());
        assert_eq!(replay.state().unwrap(), previous);
        assert_eq!(usage().branches, before.branches);
        assert!(
            Request {
                tick: 1198,
                action: Action::Eat
            }
            .apply(1198)
            .is_err()
        );
    }
}
