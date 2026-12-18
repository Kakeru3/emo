//! Single-operation, synthetic REFERENCE_ONLY Gateway decisions.
//!
//! The host serializes independent local facts with each event. This component
//! has no storage, transport, socket, execution, or result-publication path.
pub mod bound;
mod clock;
mod records;
mod rpc;

use crate::valid_id;
use emo_contracts::Contracts;
use prost::Message;
use std::sync::Arc;

pub use clock::{Forecast, Interval, Lease, Sync};
pub use records::*;
pub use rpc::*;

const MAX: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Principal,
    Binding,
    Digest,
    Envelope,
    Precondition,
    Plan,
    LocalRecord,
    Head,
    Progress,
    Claim,
    Ledger,
    Phase,
    Clock,
    Tick,
    Overflow,
    Limit,
    Expired,
    Schedule,
    Lag,
    Size,
    Wire,
    Timeout,
    Deadline,
    Conflict,
    Pending,
    Response,
    Target,
    Safety,
    Database,
    Coordinator,
    Authority,
    Cancelled,
    Terminal,
    EndObserved,
    Restart,
}

type Check<T = ()> = Result<T, Error>;

fn require(condition: bool, reason: Error) -> Check {
    if condition { Ok(()) } else { Err(reason) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Coordinator,
    Gateway,
    Worker,
    Observer,
    WorldBridge,
}

struct Principal {
    issuer: Arc<()>,
    name: String,
    role: Role,
}

/// An opaque local handle. Copying a handle refers to the same principal.
/// Issuing even the same name and role again creates a different principal.
#[derive(Clone)]
pub struct Peer(Arc<Principal>);
impl Peer {
    fn same(&self, other: &Peer) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The host owns one registration. Consuming it also prevents resetting the
/// operation with the same peers and a new starting clock.
#[derive(Default)]
pub struct Registry(Arc<()>);

impl Registry {
    pub fn peer(&self, role: Role, name: &str) -> Peer {
        Peer(Arc::new(Principal {
            issuer: self.0.clone(),
            role,
            name: name.to_owned(),
        }))
    }

    pub fn register(
        self,
        contracts: &Contracts,
        coordinator: &Peer,
        gateway: &Peer,
        selection: Selection,
        base: Stored,
        forecast: Forecast,
    ) -> Check<Gateway> {
        for (peer, role) in [(coordinator, Role::Coordinator), (gateway, Role::Gateway)] {
            require(
                Arc::ptr_eq(&self.0, &peer.0.issuer)
                    && peer.0.role == role
                    && valid_id(&peer.0.name),
                Error::Principal,
            )?;
        }
        selection.verify(contracts, &base)?;
        let hard = forecast.limit(&selection)?;
        Ok(Gateway {
            coordinator: coordinator.clone(),
            gateway: gateway.clone(),
            now: selection.chosen_ns,
            head_read_ns: selection.chosen_ns,
            reading: selection.own.clone(),
            selection,
            forecast,
            hard,
            commits: vec![base],
            stop_history: Vec::new(),
            success_reported: false,
            claim: None,
            claim_deadline: None,
            receipt: None,
            initial: None,
            start: None,
            rounds: vec![],
            phase: Phase::Selected,
            stopped: None,
            isolation: None,
            readable: true,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Selected,
    Committed,
    Claimed,
    Received,
    Accepted,
    Running,
    NotStarted,
    Ended,
    Waiting,
    Released,
    Unproved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    /// No trustworthy timestamp can be reported for clock failure.
    pub at_ns: Option<u64>,
    pub reason: Error,
}

#[derive(Clone, Debug)]
pub struct Start {
    pub at_ns: u64,
    pub ingress: u64,
    pub on: Option<u64>,
    pub off: Option<u64>,
}

/// One trusted observation by the host. These are not RPC parameters.
/// A missing DB read is normal on a local watchdog invocation.
pub struct Current {
    pub now_ns: Option<u64>,
    pub domain: String,
    pub writer: Peer,
    pub authority: Binding,
    /// Independent operation key for both the current execution record and hold.
    pub operation: Operation,
    pub readable: bool,
    pub authorized: bool,
    pub database: bool,
    pub coordinator: bool,
    pub paused: bool,
    pub cancel: bool,
    pub catchup_cycles: Option<u8>,
    pub lag_ms: Option<u64>,
    pub limit_ns: Option<u64>,
    pub status: Status,
    pub reading: Reading,
    pub exclusive: bool,
    pub opportunity: bool,
}

/// Only Call and Reply carry arbitrary wire data. The host supplies all
/// transitions, including loss notification and the actual start boundary.
pub enum Event<'a> {
    /// Receiver-side clock and safety checks, also during silence.
    Watch,
    /// Coordinator-side detection of a missed issue or reply.
    CheckSchedule,
    Restart,
    Commit,
    Claim(&'a Claim),
    Submit {
        call: Call<'a>,
        receipt: Option<&'a Receipt>,
    },
    Start {
        press: &'a [u8],
        ingress: u64,
    },
    Issue {
        request_id: &'a str,
        sequence: u64,
        deadline_ns: u64,
    },
    Renew(Call<'a>),
    /// Revalidate and apply the one immutable pending submission or renewal.
    Apply,
    Reply(Reply<'a>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Observed,
    Committed,
    Claimed,
    Pending,
    Known,
    Accepted,
    Started,
    Issued(Vec<u8>),
    Ack {
        bytes: Vec<u8>,
        deadline_ns: u64,
        replay: bool,
    },
    Matched,
    Historical,
}

/// A local observation of the decision; not a permit or a sendable packet.
#[derive(Debug)]
pub struct Release {
    pub operation: Operation,
    pub binding: Binding,
    pub original: Vec<u8>,
    pub at_ns: u64,
    pub until_ns: u64,
}

#[derive(Debug)]
#[must_use = "inspect release even when the RPC failed"]
pub struct Outcome {
    pub result: Check<Decision>,
    pub release: Option<Release>,
    pub phase: Phase,
    pub stopped: Option<Stop>,
    pub isolation: Option<Error>,
}

pub struct Gateway {
    coordinator: Peer,
    gateway: Peer,
    selection: Selection,
    commits: Vec<Stored>,
    stop_history: Vec<Stored>,
    // Used only to detect contradictory reports. No effect is certified here.
    success_reported: bool,
    forecast: Forecast,
    hard: u64,
    now: u64,
    head_read_ns: u64,
    reading: Reading,
    readable: bool,
    phase: Phase,
    claim: Option<Claim>,
    claim_deadline: Option<u64>,
    receipt: Option<Receipt>,
    initial: Option<Lease>,
    start: Option<Start>,
    rounds: Vec<Round>,
    stopped: Option<Stop>,
    isolation: Option<Error>,
}

impl Gateway {
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn head(&self) -> &Stored {
        self.commits.last().expect("registered anchor")
    }
    pub fn commits(&self) -> &[Stored] {
        &self.commits
    }
    pub fn start(&self) -> Option<&Start> {
        self.start.as_ref()
    }
    pub fn initial(&self) -> Option<&Lease> {
        self.initial.as_ref()
    }
    pub fn rounds(&self) -> &[Round] {
        &self.rounds
    }
    pub fn latest(&self) -> Option<&Lease> {
        self.rounds
            .iter()
            .rev()
            .find_map(|r| r.application.as_ref().map(|a| &a.lease))
            .or(self.initial())
    }
    pub fn hard_limit_ns(&self) -> u64 {
        self.hard
    }
    pub fn stop_limit_ns(&self) -> Option<u64> {
        self.latest().map(|l| l.stop_ns.min(self.hard))
    }

    fn stop(&mut self, reason: Error) {
        if self.stopped.is_some() {
            return;
        }
        self.stopped = Some(Stop {
            at_ns: (reason != Error::Clock).then_some(self.now),
            reason,
        });
        self.phase = if self.start.is_none() {
            Phase::NotStarted
        } else {
            Phase::Waiting
        };
    }

    fn isolate(&mut self, reason: Error) {
        self.stop(reason);
        if self.phase == Phase::Waiting {
            self.isolation = Some(reason);
            self.phase = Phase::Unproved;
        }
    }

    fn finish_stop(&mut self, opportunity: bool) -> Option<Release> {
        if self.phase != Phase::Waiting || !opportunity {
            return None;
        }
        let until_ns = self.stop_limit_ns()?;
        debug_assert!(self.now < until_ns);
        self.phase = Phase::Released;
        Some(Release {
            binding: self.selection.binding.clone(),
            operation: self.selection.operation.clone(),
            original: self.selection.plan.release.clone(),
            at_ns: self.now,
            until_ns,
        })
    }

    fn same_target(&self, c: &Current) -> bool {
        let b = &self.selection.binding;
        let old = self.selection.own.facts.as_ref().expect("registered facts");
        c.writer.same(&self.coordinator)
            && c.operation == self.selection.operation
            && b.same_receiver(&c.authority)
            && b.same_receiver(&c.reading.binding)
            && c.exclusive
            && c.reading.facts.as_ref().is_some_and(|f| {
                f.alive
                    && f.owner == old.owner
                    && f.inventory == old.inventory
                    && f.selected_slot == old.selected_slot
                    && f.main_hand
            })
    }

    fn observe(&mut self, reading: &Reading, previous_ns: u64) -> Check {
        self.forecast
            .check(&self.selection, self.now, &self.reading, reading)?;
        let fresh_sync = reading.sync != self.reading.sync;
        if fresh_sync {
            require(
                reading
                    .sync
                    .as_ref()
                    .is_some_and(|g| g.received_ns >= previous_ns),
                Error::Tick,
            )?;
        }
        if reading.ingress == self.reading.ingress {
            // The independently managed goal fence may have changed without
            // a new body sample. The physical target was already checked.
            return require(
                !fresh_sync
                    && reading.facts == self.reading.facts
                    && reading.signal == self.reading.signal,
                Error::Target,
            );
        }
        let seq = reading.ingress;
        require(seq == self.reading.ingress + 1, Error::Target)?;
        match reading.signal {
            Signal::OtherSample => (),
            Signal::CompetingUse => return Err(Error::Target),
            Signal::MainOn => {
                let start = self.start.as_mut().ok_or(Error::Target)?;
                require(start.on.is_none() && start.ingress < seq, Error::Target)?;
                start.on = Some(seq);
            }
            Signal::MainOff => {
                let start = self.start.as_mut().ok_or(Error::Target)?;
                require(
                    start.on.is_some_and(|on| on < seq) && start.off.is_none(),
                    Error::Target,
                )?;
                start.off = Some(seq);
                if matches!(self.phase, Phase::Running | Phase::Waiting) {
                    self.stop(Error::EndObserved);
                    self.phase = Phase::Ended;
                }
            }
        }
        if self.start.is_some()
            && !reading
                .facts
                .as_ref()
                .zip(self.reading.facts.as_ref())
                .is_some_and(|(new, old)| new.continues(old))
        {
            self.stop(Error::Safety);
        }
        self.reading = reading.clone();
        Ok(())
    }

    /// R-015 positive evidence can arrive on either trusted channel. Reconcile
    /// it before interpreting an off sample, cancelling, or deciding to release.
    fn reconcile_nonexecution(&mut self, c: &Current, saved: Option<Status>) -> bool {
        self.success_reported |= c.status == Status::Succeeded || saved == Some(Status::Succeeded);
        if self.phase != Phase::NotStarted
            && c.status != Status::NotExecuted
            && saved != Some(Status::NotExecuted)
        {
            return false;
        }
        if self.start.as_ref().is_some_and(|s| {
            self.success_reported || s.on.is_some() || c.reading.signal != Signal::OtherSample
        }) {
            // A contradiction can only weaken a conclusion, even if the two
            // facts arrived on successive calls at the same instant.
            self.stop(Error::Target);
            self.isolation = Some(Error::Target);
            self.phase = Phase::Unproved;
        } else {
            self.stop(Error::Terminal);
            self.phase = Phase::NotStarted;
        }
        true
    }

    /// Bind both local and stored observations to this instant and receiver.
    fn begin_inspection(&mut self, c: &Current) -> Option<u64> {
        let b = &self.selection.binding;
        self.readable &= c.readable
            && c.authorized
            && c.writer.same(&self.coordinator)
            && c.operation == self.selection.operation
            && c.authority == *b
            && c.reading.binding == *b;
        let Some(now) = c.now_ns.filter(|&t| t >= self.now && c.domain == b.domain) else {
            self.readable = false;
            self.isolate(Error::Clock);
            return None;
        };
        let previous_ns = self.now;
        self.now = now;
        // Late evidence cannot repair uncertainty or reissue a spent stop.
        if matches!(self.phase, Phase::Released | Phase::Unproved)
            || (self.phase == Phase::NotStarted && self.start.is_none())
        {
            return None;
        }
        if !self.same_target(c) {
            self.isolate(Error::Target);
            return None;
        }
        Some(previous_ns)
    }

    fn inspect(&mut self, c: &Current, previous_ns: u64, saved: Option<Status>) {
        if self.reconcile_nonexecution(c, saved) || self.phase == Phase::Ended {
            return;
        }
        let now = self.now;
        self.hard = self.hard.min(c.limit_ns.unwrap_or(u64::MAX));
        if now >= self.hard || self.stop_limit_ns().is_some_and(|limit| now >= limit) {
            return self.isolate(Error::Limit);
        }
        if let Err(e) = self.observe(&c.reading, previous_ns) {
            return self.isolate(e);
        }
        if self.stopped.is_some() {
            return;
        }
        let expected = match self.phase {
            Phase::Selected => Status::Selected,
            Phase::Committed | Phase::Claimed => Status::Committed,
            Phase::Received | Phase::Accepted => Status::Accepted,
            Phase::Running => Status::Running,
            _ => return,
        };
        if !self.readable {
            self.stop(Error::Authority)
        } else if !c.database {
            self.stop(Error::Database)
        } else if !c.coordinator {
            self.stop(Error::Coordinator)
        } else if c.cancel {
            self.stop(Error::Cancelled)
        } else if c.status != expected {
            self.stop(Error::Terminal)
        } else if c.paused {
            self.stop(Error::Safety)
        } else if !matches!(c.catchup_cycles, Some(0..=4)) || !matches!(c.lag_ms, Some(0..=2000)) {
            self.stop(Error::Lag)
        } else if self.start.is_none() && self.reading.facts != self.selection.own.facts {
            self.stop(Error::Precondition)
        } else if self.latest().is_some_and(|l| l.expires_ns >= self.hard) {
            self.stop(Error::Limit)
        } else if self.latest().is_some_and(|l| now >= l.expires_ns)
            || (self.start.is_none() && self.initial.as_ref().is_some_and(|l| now >= l.expires_ns))
        {
            self.stop(Error::Expired)
        } else if self
            .pending_deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            self.stop(Error::Deadline)
        }
    }

    /// Serialize the trusted observation and event at a single local instant.
    /// `read` is the host's latest independent read, required on each new
    /// commitment, claim, submit, start, issue, renewal arrival and application.
    pub fn process(
        &mut self,
        current: &Current,
        read: Option<&Stored>,
        event: Event<'_>,
    ) -> Outcome {
        let (checked, saved) = if let Some(previous_ns) = self.begin_inspection(current) {
            let checked = self.check_read(read);
            let saved = checked.stop_evidence().filter(|_| self.initial.is_some());
            self.inspect(current, previous_ns, saved.map(|r| r.row.status));
            (checked, saved)
        } else {
            (CheckedRead::Missing, None)
        };
        if matches!(event, Event::Restart) {
            self.readable = false;
            self.isolate(Error::Restart);
        }
        if let Some(index) = read {
            // The host's current index is independent of untrusted RPC bytes.
            // A replacement writer or physical target cannot inherit a stop.
            if !self.selection.binding.same_receiver(&index.row.binding) {
                self.readable = false;
                self.isolate(Error::Target);
            } else if index.row.binding != self.selection.binding {
                self.readable = false;
                self.stop(Error::Authority);
            } else if !matches!(event, Event::Commit) && !matches!(checked, CheckedRead::Same(_)) {
                self.stop(Error::Head);
            }
        }
        // The local stop is independent of RPC authentication, replay and
        // parsing errors. Nothing in dispatch can bypass this finalization.
        let result = self.dispatch(current, checked, event);
        // Commit advances the active chain only while open. Once closed, keep
        // each verified original for later contradictions even across an end,
        // a local nonexecution report, or a rejected RPC.
        if self.stopped.is_some()
            && self.start.is_some()
            && let Some(index) = saved
        {
            self.stop_history.push(index.clone());
            self.head_read_ns = self.now;
        }
        let release = self.finish_stop(current.opportunity);
        Outcome {
            result,
            release,
            phase: self.phase,
            stopped: self.stopped,
            isolation: self.isolation,
        }
    }

    fn active(&self) -> Check {
        match self.stopped {
            Some(s) => Err(s.reason),
            None => Ok(()),
        }
    }

    fn read_head(&self, read: Option<&Stored>) -> Check {
        require(read == Some(self.head()), Error::Head)
    }

    fn dispatch(
        &mut self,
        c: &Current,
        checked: CheckedRead<'_>,
        event: Event<'_>,
    ) -> Check<Decision> {
        let read = match checked {
            CheckedRead::Same(record) => Some(record),
            _ => None,
        };
        // The three RPC paths must authenticate even for history, and malformed
        // or unrelated wire input must never cancel an authorized operation.
        match event {
            Event::Watch | Event::Restart => return Ok(Decision::Observed),
            Event::Submit { call, receipt } => return self.submit(call, receipt, read),
            Event::Renew(call) => return self.renew(call, read),
            Event::Reply(reply) => return self.reply(reply),
            _ => (),
        }
        self.active()?;
        let result = match event {
            Event::Commit => self.commit(checked).map(|()| {
                if self.phase == Phase::Selected {
                    self.phase = Phase::Committed;
                }
                Decision::Committed
            }),
            Event::CheckSchedule => self.check_schedule(),
            Event::Issue {
                request_id,
                sequence,
                deadline_ns,
            } => self.issue(request_id, sequence, deadline_ns, read),
            Event::Claim(claim) => self.claim(claim, read),
            Event::Start { press, ingress } => {
                require(self.phase == Phase::Accepted && c.opportunity, Error::Phase)?;
                require(!self.unresolved(), Error::Pending)?;
                require(
                    press == self.selection.plan.press && ingress == self.reading.ingress,
                    Error::Plan,
                )?;
                self.read_head(read).map(|()| {
                    self.start = Some(Start {
                        at_ns: self.now,
                        ingress,
                        on: None,
                        off: None,
                    });
                    self.phase = Phase::Running;
                    Decision::Started
                })
            }
            Event::Apply => self.apply(read),
            _ => unreachable!("handled above"),
        };
        // Only a trusted local transition or a verified, outstanding renewal
        // can establish failure. A premature attempt does not consume a slot.
        if let Err(e) = result
            && !matches!(e, Error::Phase | Error::Pending | Error::Conflict)
        {
            self.stop(e);
        }
        result
    }
}
