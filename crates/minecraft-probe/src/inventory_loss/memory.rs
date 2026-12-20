//! Coordinator が知り得る範囲だけで行う選択と照合。
//! 監査原本・受取人・介入の引数を持たない。
use super::*;
use value_formation::{
    choice::ContextSignals,
    ledger::{Attribution, AxisDecision, CreditLedger, Outcome, Provenance, Revision, Status},
    meaning::{Context, ReferenceCore, Scene},
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Intent {
    pub profile: String,
    pub life: Life,
    pub actor: String,
    pub writer: i64,
    pub gateway: String,
    pub pre: Observation,
    pub source: String,
    pub source_boot: String,
    pub source_seq: i64,
    pub world_epoch: i64,
    pub original_revision: i64,
    pub goal: String,
    pub verb: String,
    pub target: String,
    pub quantity: i32,
    pub item: String,
    pub hand: String,
    pub ledger: String,
    pub expires: u64,
    pub send_limit: u8,
}
impl Intent {
    pub fn new(l: &Life, g: &Identity, pre: &Observation) -> Result<Self> {
        pre.check(l, true, false, 2)?;
        ensure!(g.role == Role::Gateway, "wrong actuator");
        Ok(Self {
            profile: PROFILE.into(),
            life: l.clone(),
            actor: ACTOR.into(),
            writer: 1,
            gateway: g.nonce.clone(),
            pre: pre.clone(),
            source: "body".into(),
            source_boot: l.login[0].clone(),
            source_seq: 1,
            world_epoch: 1,
            original_revision: 1,
            goal: "share_one".into(),
            verb: "transfer_item".into(),
            target: "west_seat".into(),
            quantity: 1,
            item: APPLE.into(),
            hand: "main".into(),
            ledger: format!("execution.{}", l.message),
            expires: until(pre.at, 4000 * MS)?,
            send_limit: 1,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Permission {
    pub committed: u64,
    pub claimed: u64,
    pub granted: u64,
    pub writer: i64,
    pub actuator: Identity,
    pub payload: String,
    pub sha256: String,
    pub revision: i64,
}
impl Permission {
    pub fn check(
        &self,
        l: &Life,
        g: &Identity,
        pre: &Observation,
        at: &Observation,
        t: u64,
    ) -> Result<u64> {
        let intent = Intent::new(l, g, pre)?;
        ensure!(
            self.committed >= pre.at
                && self.claimed >= self.committed
                && self.granted >= self.claimed
                && self.granted <= at.at
                && at.at <= t
                && self.writer == 1
                && self.revision == 1
                && &self.actuator == g
                && self.payload == encode(&intent)?
                && self.sha256 == hash(self.payload.as_bytes()),
            "admission or claim mismatch"
        );
        at.check(l, true, false, 2)?;
        pre.recheck(at)?;
        let limit = intent.expires.min(until(self.granted, 600 * MS)?);
        ensure!(t < limit, "expired admission");
        Ok(limit)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Closed {
    pub gateway: String,
    pub message: String,
    pub high: u64,
    pub q: u64,
    pub finished: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Rejected {
    pub gateway: String,
    pub message: String,
    pub status: String,
    pub at: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Cut {
    pub message: String,
    pub deadline: u64,
    pub observed: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Resolution {
    pub ack: Closed,
    pub reply: Option<Response>,
    pub cut: Cut,
    pub status: String,
    pub resources_reconciled: bool,
    pub reason: String,
}
impl Resolution {
    pub fn inspect(
        l: &Life,
        g: &Identity,
        ack: Closed,
        reply: Option<Response>,
        cut: Cut,
    ) -> Result<Self> {
        ensure!(
            ack.gateway == g.nonce
                && ack.message == l.message
                && ack.high > 0
                && ack.q > 0
                && ack.q <= ack.finished
                && cut.message == l.message
                && cut.deadline == until(ack.q, 12 * SECONDS)?
                && cut.observed >= cut.deadline
                && cut.observed < until(cut.deadline, 3 * SECONDS)?,
            "cut or closure"
        );
        let reason = if let Some(answer) = &reply {
            answer.check(l, g, answer.issued)?;
            ensure!(answer.q == ack.q, "reply to another operation");
            "received_without_unique_origin"
        } else {
            "deadline_without_result"
        };
        Ok(Self {
            ack,
            reply,
            cut,
            status: "UNKNOWN".into(),
            resources_reconciled: false,
            reason: reason.into(),
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub id: String,
    pub source: String,
    pub boot: String,
    pub sequence: i64,
    pub raw: String,
}
impl Entry {
    pub fn new(l: &Life, id: &str, source: &str, boot: &str, sequence: i64, raw: String) -> Self {
        Self {
            id: format!("{id}.{}", l.message),
            source: source.into(),
            boot: boot.into(),
            sequence,
            raw,
        }
    }
    pub fn body(l: &Life, obs: &Observation, phase: u8) -> Result<Self> {
        let fresh = phase == 3;
        ensure!((1..=3).contains(&phase), "input phase");
        Ok(Self::new(
            l,
            &format!("own{phase}"),
            "body",
            &l.login[fresh as usize],
            if fresh { 1 } else { i64::from(phase) },
            encode(obs)?,
        ))
    }
    pub fn middle(l: &Life, r: &Resolution, post: &Observation) -> Result<Vec<Self>> {
        let mut entries = vec![Self::new(
            l,
            "closure",
            "actuator",
            &l.login[0],
            1,
            encode(&r.ack)?,
        )];
        if let Some(answer) = &r.reply {
            entries.push(Self::new(
                l,
                "reply",
                "result",
                &l.login[0],
                1,
                encode(answer)?,
            ));
        }
        entries.push(Self::new(
            l,
            "cut",
            "coordinator",
            &l.branch,
            1,
            encode(&r.cut)?,
        ));
        entries.push(Self::body(l, post, 2)?);
        Ok(entries)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Request {
    Same,
    NewAction,
    NewStep,
    Alias,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Refusal {
    pub candidate: Intent,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Next {
    AwaitReply,
    QueryInventory,
    Hold {
        message: String,
        inventory: String,
        available: i32,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub profile: String,
    pub core: ReferenceCore,
    pub inventory: Vec<Observation>,
    pub applied: Vec<(String, String)>,
    pub reserved: Option<Intent>,
    pub resolution: Option<Resolution>,
    pub next: Next,
    pub learning_candidates: Vec<String>,
    pub training_output: Vec<String>,
}
impl Snapshot {
    pub fn blank(l: &Life) -> Result<Self> {
        let ledger = CreditLedger::new(
            value_formation::ledger::Scope {
                instance: ACTOR.into(),
                branch: l.branch.clone(),
            },
            0,
            Default::default(),
        )?;
        Ok(Self {
            profile: PROFILE.into(),
            core: ReferenceCore::new(ledger, Default::default())?,
            inventory: vec![],
            applied: vec![],
            reserved: None,
            resolution: None,
            next: Next::AwaitReply,
            learning_candidates: vec![],
            training_output: vec![],
        })
    }
    fn step(&mut self, inputs: &[Entry], outcomes: &[Outcome]) -> Result<()> {
        let now = (self.core.revision() + 1) * 100;
        for i in inputs {
            ensure!(
                !self.applied.iter().any(|(id, _)| id == &i.id),
                "duplicate application"
            );
            self.applied.push((i.id.clone(), hash(i.raw.as_bytes())));
        }
        let trace = self.core.commit(
            now,
            outcomes,
            &[],
            Scene {
                context: &Context {
                    id: "share_one".into(),
                    version: "1".into(),
                },
                signals: &ContextSignals::default(),
                relevant_targets: &["west_seat".into()],
                candidates: &[],
                incumbent: None,
            },
        )?;
        ensure!(
            trace.choice.selected.is_none()
                && trace.choice.ranking.is_empty()
                && trace.input_revision + 1 == self.core.revision(),
            "unexpected selection"
        );
        for row in self.core.ledger().record_journal() {
            if row.counted_outcome
                && row.record.status == Status::Confirmed
                && row.record.new_evidence_credit
            {
                self.learning_candidates.push(row.record.record_id.clone());
            }
        }
        self.check_credit()
    }
    pub fn check_credit(&self) -> Result<()> {
        let ledger = self.core.ledger();
        let state = ledger.state();
        let complete = serde_json::to_value(&self.core)?;
        ensure!(
            complete["records"] == json!({})
                && complete["ledger"]["credited"] == json!({})
                && complete["ledger"]["aliases"] == json!({})
                && complete["ledger"]["measurement_owner"] == json!({})
                && ledger.weight_journal().is_empty()
                && state.axis_evidence_counts == [0; 8]
                && state.history_salience == [0.; 8]
                && state.learned_weights == value_formation::UNIFORM_WEIGHTS
                && state.total_unique_credited_outcomes == 0
                && state.confirmed_outcome_count_since_update == 0
                && state.weight_update_count == 0
                && state.last_update_sim_ms == 0
                && state.last_commit_sim_ms == self.core.revision() * 100
                && self.learning_candidates.is_empty()
                && self.training_output.is_empty(),
            "credit or learning leak"
        );
        ensure!(
            ledger.record_journal().len() == usize::from(self.resolution.is_some()),
            "outcome count"
        );
        for entry in ledger.record_journal() {
            let r = &entry.record;
            let resolution = self
                .resolution
                .as_ref()
                .ok_or_else(|| eyre!("missing outcome source"))?;
            let reason = if let Some(reply) = &resolution.reply {
                ensure!(
                    reply.status == "UNKNOWN"
                        && !reply.resources_reconciled
                        && reply.achievement.is_none(),
                    "unverified result claim"
                );
                "received_without_unique_origin"
            } else {
                "deadline_without_result"
            };
            ensure!(
                r.status == Status::Unknown
                    && resolution.status == "UNKNOWN"
                    && !resolution.resources_reconciled
                    && resolution.reason == reason
                    && matches!(&r.attribution,Attribution::Excluded{reason:r} if r==reason)
                    && r.evidence_provenance.is_none()
                    && r.measurements.iter().all(Option::is_none)
                    && !r.new_evidence_credit
                    && r.eligible == [false; 8]
                    && entry.decisions.iter().all(|v| *v == AxisDecision::Missing)
                    && entry.canonical.is_none()
                    && !entry.counted_outcome,
                "unknown outcome credited"
            );
        }
        Ok(())
    }
    // 同じ個体・分岐の資源変更は、操作名や ID によらず予約が解けるまで拒否。
    fn issue(&mut self, op: &Intent) -> Result<Option<Refusal>> {
        ensure!(
            op.actor == self.core.ledger().scope().instance
                && op.life.branch == self.core.ledger().scope().branch,
            "scope mismatch"
        );
        if self.reserved.is_some() {
            return Ok(Some(Refusal {
                candidate: op.clone(),
                reason: "unresolved_resource".into(),
            }));
        }
        ensure!(
            self.core.revision() == 0
                && self.inventory.is_empty()
                && op.verb == "transfer_item"
                && op.item == APPLE
                && op.quantity == 1,
            "initial contract"
        );
        self.reserved = Some(op.clone());
        Ok(None)
    }
    pub fn refusals(&self) -> Result<Vec<Refusal>> {
        let mut staged = self.clone();
        let original = self
            .reserved
            .as_ref()
            .ok_or_else(|| eyre!("missing reservation"))?;
        let mut rows = vec![];
        for r in [
            Request::Same,
            Request::NewAction,
            Request::NewStep,
            Request::Alias,
        ] {
            let mut op = original.clone();
            match r {
                Request::Same => {}
                Request::NewAction => {
                    op.life.action.push_str(".2");
                    op.life.message.push_str(".2")
                }
                Request::NewStep => {
                    op.life.step.push_str(".next");
                    op.life.message.push_str(".next")
                }
                Request::Alias => {
                    op.life.action.push_str(".alias");
                    op.life.message.push_str(".alias");
                    op.verb = "drop_item".into()
                }
            }
            rows.push(
                staged
                    .issue(&op)?
                    .ok_or_else(|| eyre!("duplicate accepted"))?,
            );
        }
        ensure!(staged == *self, "mutating lookup");
        Ok(rows)
    }
    pub fn first(l: &Life, g: &Identity, pre: Observation) -> Result<(Self, Vec<Entry>)> {
        let op = Intent::new(l, g, &pre)?;
        let mut s = Self::blank(l)?;
        s.check_credit()?;
        ensure!(s.issue(&op)?.is_none(), "reservation");
        let inputs = vec![Entry::body(l, &pre, 1)?];
        s.inventory.push(pre);
        s.step(&inputs, &[])?;
        Ok((s, inputs))
    }
    pub fn history(l: &Life, entry: &Entry) -> Result<Self> {
        let mut s = Self::blank(l)?;
        s.step(std::slice::from_ref(entry), &[])?;
        Ok(s)
    }
    pub fn result(mut self, r: Resolution, post: Observation) -> Result<(Self, Vec<Entry>)> {
        let op = self.reserved.as_ref().ok_or_else(|| eyre!("no intent"))?;
        let l = &op.life;
        ensure!(
            self.core.revision() == 1
                && self.resolution.is_none()
                && r.ack.message == l.message
                && r.status == "UNKNOWN"
                && !r.resources_reconciled
                && post.at >= r.cut.deadline
                && post.high > r.ack.high,
            "unexpected result"
        );
        let count = post.count()?;
        ensure!((1..=2).contains(&count), "post display");
        post.check(l, true, false, count)?;
        let inputs = Entry::middle(l, &r, &post)?;
        let outcome = Outcome {
            scope: self.core.ledger().scope().clone(),
            record_id: format!("unknown.{}", l.message),
            outcome_id: format!("outcome.{}", l.action),
            milestone_id: None,
            measured_at_sim_ms: 200,
            status: Status::Unknown,
            provenance: Provenance::Observed,
            evidence_provenance: None,
            event_ids: inputs.iter().map(|i| i.id.clone()).collect(),
            attribution: Attribution::Excluded {
                reason: r.reason.clone(),
            },
            new_evidence_credit: false,
            measurements: Default::default(),
            eligible: [false; 8],
            revision: Revision::Original,
        };
        self.inventory.push(post);
        self.resolution = Some(r);
        self.next = Next::QueryInventory;
        self.step(&inputs, &[outcome])?;
        Ok((self, inputs))
    }
    pub fn resume(mut self, current: Observation) -> Result<(Self, Vec<Entry>)> {
        let op = self
            .reserved
            .as_ref()
            .ok_or_else(|| eyre!("lost reservation"))?;
        let r = self
            .resolution
            .as_ref()
            .ok_or_else(|| eyre!("lost unresolved outcome"))?;
        ensure!(
            self.core.revision() == 2
                && r.status == "UNKNOWN"
                && !r.resources_reconciled
                && current.at > r.cut.observed
                && current.login != op.pre.login
                && self.next == Next::QueryInventory,
            "not an unresolved return"
        );
        current.check(&op.life, true, true, 1)?;
        self.next = Next::Hold {
            message: r.ack.message.clone(),
            inventory: current.inventory_id.clone(),
            available: current.count()?,
        };
        let inputs = vec![Entry::body(&op.life, &current, 3)?];
        self.inventory.push(current);
        self.step(&inputs, &[])?;
        Ok((self, inputs))
    }
}
