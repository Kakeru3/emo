//! Exact local protobuf profile and the two halves of RenewLease.
use super::clock::{PERIOD, add};
use super::*;
use crate::{
    rpc_budget,
    wire::{LeaseAck, LeaseRenewal},
};
use emo_contracts::MAX_ENVELOPE_BYTES;
use tonic::Request;

const RPC_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Pending,
    Unknown,
    Confirmed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub binding: Binding,
    pub operation: Operation,
    pub head: Head,
    pub ticket: String,
    pub count: u32,
    pub delivery: Delivery,
    pub at_ns: u64,
    pub deadline_ns: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Receipt {
    pub claim: Claim,
    pub plan: Plan,
    pub saved_ns: Option<u64>,
    pub status: Status,
    pub count: u32,
}

pub struct Call<'a> {
    pub from: &'a Peer,
    pub to: &'a Peer,
    pub binding: &'a Binding,
    /// Host's original absolute cutoff for this invocation.
    pub deadline_ns: u64,
    pub request: &'a Request<Vec<u8>>,
}

pub struct Reply<'a> {
    pub from: &'a Peer,
    pub to: &'a Peer,
    pub binding: &'a Binding,
    pub request: &'a [u8],
    pub ack: &'a [u8],
    /// Cutoff for the invocation that actually returned these bytes.
    pub deadline_ns: u64,
}

#[derive(Debug)]
pub struct Arrival {
    pub at_ns: u64,
    pub deadline_ns: u64,
}

#[derive(Debug)]
pub struct Application {
    pub lease: Lease,
    pub ack: LeaseAck,
    pub bytes: Vec<u8>,
    pub replies: Vec<Transmission>,
    pub intakes: Vec<Intake>,
    pub matched_ns: Option<u64>,
}

#[derive(Debug)]
pub struct Intake {
    pub at_ns: u64,
    pub deadline_ns: u64,
    pub historical: bool,
}

#[derive(Debug)]
pub struct Transmission {
    pub at_ns: u64,
    pub deadline_ns: u64,
    pub replay: bool,
}

#[derive(Debug)]
pub struct Round {
    pub request: LeaseRenewal,
    pub bytes: Vec<u8>,
    pub head: Head,
    pub scheduled_ns: u64,
    pub issued_ns: u64,
    pub deadline_ns: u64,
    pub arrival: Option<Arrival>,
    pub application: Option<Application>,
}

fn decode<M: Message + Default>(raw: &[u8]) -> Check<M> {
    require(raw.len() <= RPC_LIMIT, Error::Size)?;
    let message = M::decode(raw).map_err(|_| Error::Wire)?;
    require(message.encode_to_vec() == raw, Error::Wire)?;
    Ok(message)
}

impl Gateway {
    fn authenticate(&self, from: &Peer, to: &Peer, binding: &Binding, response: bool) -> Check {
        let (sender, receiver) = if response {
            (&self.gateway, &self.coordinator)
        } else {
            (&self.coordinator, &self.gateway)
        };
        require(sender.same(from) && receiver.same(to), Error::Principal)?;
        require(self.readable, Error::Authority)?;
        require(*binding == self.selection.binding, Error::Binding)
    }

    fn budget(&self, call: &Call<'_>) -> Check<u64> {
        let rpc = call.request;
        require(
            rpc.metadata().get_all("grpc-timeout").iter().count() == 1,
            Error::Timeout,
        )?;
        let budget = rpc_budget(rpc).map_err(|_| Error::Timeout)?;
        require(!budget.is_zero(), Error::Timeout)?;
        let delta = u64::try_from(budget.as_nanos()).map_err(|_| Error::Overflow)?;
        let deadline = add(self.now, delta)?.min(call.deadline_ns);
        require(self.now < deadline, Error::Deadline)?;
        Ok(deadline)
    }

    pub(super) fn claim(&mut self, claim: &Claim, read: Option<&Stored>) -> Check<Decision> {
        self.read_head(read)?;
        require(
            self.phase == Phase::Committed
                && self.claim.is_none()
                && claim.head == self.head().head
                && claim.binding == self.selection.binding
                && claim.operation == self.selection.operation
                && claim.delivery == Delivery::Unknown
                && valid_id(&claim.ticket)
                && claim.count == 1
                && claim.at_ns == self.now
                && claim.at_ns < claim.deadline_ns,
            Error::Claim,
        )?;
        self.claim = Some(claim.clone());
        self.phase = Phase::Claimed;
        Ok(Decision::Claimed)
    }

    pub(super) fn submit(
        &mut self,
        call: Call<'_>,
        receipt: Option<&Receipt>,
        read: Option<&Stored>,
    ) -> Check<Decision> {
        self.authenticate(call.from, call.to, call.binding, false)?;
        let deadline = self.budget(&call)?;
        let raw = call.request.get_ref();
        require(raw.len() <= MAX_ENVELOPE_BYTES, Error::Size)?;
        // The only original was fully checked by decode_envelope on registration.
        require(*raw == self.selection.plan.intent, Error::Conflict)?;
        if self.receipt.is_some() {
            return Ok(Decision::Known);
        }
        self.active()?;
        require(self.phase == Phase::Claimed, Error::Phase)?;
        let claim = self.claim.as_ref().ok_or(Error::Claim)?;
        let Some(record) = receipt.filter(|record| {
            &record.claim == claim
                && record.plan == self.selection.plan
                && record.count == 1
                && record.saved_ns == Some(self.now)
                && record.status == Status::Accepted
        }) else {
            self.stop(Error::Ledger);
            return Err(Error::Ledger);
        };
        if let Err(e) = self.read_head(read) {
            self.stop(e);
            return Err(e);
        }
        self.receipt = Some(record.clone());
        self.phase = Phase::Received;
        self.claim_deadline = Some(deadline.min(claim.deadline_ns));
        Ok(Decision::Pending)
    }

    pub(super) fn pending_deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Claimed => self.claim.as_ref().map(|c| c.deadline_ns),
            Phase::Received => self.claim_deadline,
            _ => self
                .rounds
                .last()
                .filter(|r| r.application.is_none())?
                .arrival
                .as_ref()
                .map(|a| a.deadline_ns),
        }
    }

    pub(super) fn unresolved(&self) -> bool {
        self.rounds.last().is_some_and(|r| {
            r.application
                .as_ref()
                .is_none_or(|a| a.matched_ns.is_none())
        })
    }

    /// A scheduler check is explicit. A silent or partitioned coordinator
    /// cannot cause the Gateway to invent an early notification.
    pub(super) fn check_schedule(&self) -> Check<Decision> {
        require(self.now < add(self.due()?, PERIOD)?, Error::Schedule)?;
        if let Some(r) = self.rounds.last()
            && self.unresolved()
        {
            require(
                self.now < r.arrival.as_ref().map_or(r.deadline_ns, |a| a.deadline_ns),
                Error::Deadline,
            )?;
        }
        Ok(Decision::Observed)
    }

    fn renewal(&self, request_id: &str, sequence: u64, revision: u64) -> LeaseRenewal {
        let s = &self.selection;
        LeaseRenewal {
            request_id: request_id.to_owned(),
            scope: Some(s.binding.scope.clone()),
            action_id: s.operation.action_id.clone(),
            step_id: s.operation.step_id.clone(),
            caller_fence: Some(s.binding.fence),
            world: Some(s.binding.world.clone()),
            lease_sequence: Some(sequence),
            committed_state_revision: Some(revision),
            requested_duration_ms: 300,
        }
    }

    fn progress(&self, read: Option<&Stored>) -> Check {
        self.read_head(read)?;
        let row = &self.head().row;
        let last = self.latest().ok_or(Error::Phase)?;
        require(
            row.kind == Kind::Core
                && row.revision > last.head.revision
                && row.step > last.step
                && row
                    .committed_ns
                    .is_some_and(|t| t >= last.applied_ns && t <= self.now)
                && matches!(
                    (self.phase, row.status),
                    (Phase::Accepted, Status::Accepted) | (Phase::Running, Status::Running)
                ),
            Error::Progress,
        )
    }

    pub(super) fn issue(
        &mut self,
        id: &str,
        seq: u64,
        deadline: u64,
        read: Option<&Stored>,
    ) -> Check<Decision> {
        self.check_schedule()?;
        require(!self.unresolved(), Error::Pending)?;
        let due = self.due()?;
        require(self.now >= due, Error::Phase)?;
        require(
            valid_id(id)
                && seq <= MAX
                && self
                    .rounds
                    .iter()
                    .all(|r| r.request.request_id != id && r.request.lease_sequence < Some(seq)),
            Error::Conflict,
        )?;
        require(self.now < deadline, Error::Deadline)?;
        self.progress(read)?;
        let head = self.head().head.clone();
        let request = self.renewal(id, seq, head.revision);
        let bytes = request.encode_to_vec();
        require(bytes.len() <= RPC_LIMIT, Error::Size)?;
        self.rounds.push(Round {
            request,
            bytes: bytes.clone(),
            head,
            scheduled_ns: due,
            issued_ns: self.now,
            deadline_ns: deadline,
            arrival: None,
            application: None,
        });
        Ok(Decision::Issued(bytes))
    }

    fn find_round(&self, bytes: &[u8]) -> Check<usize> {
        let req: LeaseRenewal = decode(bytes)?;
        let id = &req.request_id;
        let seq = req.lease_sequence.ok_or(Error::Wire)?;
        let revision = req.committed_state_revision.ok_or(Error::Wire)?;
        // Equality to the fully present, verified binding enforces presence,
        // ID syntax and the v2 integer limits also for nested fields.
        require(
            valid_id(id) && seq <= MAX && revision <= MAX && req == self.renewal(id, seq, revision),
            Error::Wire,
        )?;
        let index = self
            .rounds
            .iter()
            .position(|r| r.request.request_id == *id || r.request.lease_sequence == Some(seq))
            .ok_or(Error::Conflict)?;
        require(self.rounds[index].bytes == bytes, Error::Conflict)?;
        Ok(index)
    }

    pub(super) fn renew(&mut self, call: Call<'_>, read: Option<&Stored>) -> Check<Decision> {
        self.authenticate(call.from, call.to, call.binding, false)?;
        let index = self.find_round(call.request.get_ref())?;
        let round = &self.rounds[index];
        if round.application.is_none() && self.now >= round.deadline_ns {
            self.stop(Error::Deadline);
            return Err(Error::Deadline);
        }
        let deadline = self.budget(&call)?;
        if let Some(a) = &mut self.rounds[index].application {
            a.replies.push(Transmission {
                at_ns: self.now,
                deadline_ns: deadline,
                replay: true,
            });
            return Ok(Decision::Ack {
                bytes: a.bytes.clone(),
                deadline_ns: deadline,
                replay: true,
            });
        }
        self.active()?;
        let round = &self.rounds[index];
        let effective = deadline.min(round.deadline_ns);
        if let Err(e) = self.verify_round(round, read) {
            self.stop(e);
            return Err(e);
        }
        self.rounds[index].arrival.get_or_insert(Arrival {
            at_ns: self.now,
            deadline_ns: effective,
        });
        Ok(Decision::Pending)
    }

    fn verify_round(&self, round: &Round, read: Option<&Stored>) -> Check {
        self.progress(read)?;
        require(
            round.head == self.head().head && self.head().row.committed_ns <= Some(round.issued_ns),
            Error::Head,
        )
    }

    fn ack(&self, req: &LeaseRenewal) -> LeaseAck {
        let s = &self.selection;
        LeaseAck {
            request_id: req.request_id.clone(),
            action_id: s.operation.action_id.clone(),
            step_id: s.operation.step_id.clone(),
            acknowledged_fence: Some(s.binding.fence),
            lease_sequence: req.lease_sequence,
            committed_state_revision: req.committed_state_revision,
            granted_duration_ms: 300,
            gateway_boot_id: s.binding.gateway_boot.clone(),
        }
    }

    pub(super) fn apply(&mut self, read: Option<&Stored>) -> Check<Decision> {
        if self.phase == Phase::Received {
            self.read_head(read)?;
            let claim = self.claim.as_ref().ok_or(Error::Claim)?;
            let saved = self
                .receipt
                .as_ref()
                .and_then(|r| r.saved_ns)
                .ok_or(Error::Ledger)?;
            let deadline = self.claim_deadline.ok_or(Error::Deadline)?;
            self.initial = Some(self.lease(claim.at_ns, saved, deadline)?);
            self.phase = Phase::Accepted;
            return Ok(Decision::Accepted);
        }
        let round = self
            .rounds
            .last()
            .filter(|r| r.application.is_none())
            .ok_or(Error::Phase)?;
        let arrival = round.arrival.as_ref().ok_or(Error::Phase)?;
        self.verify_round(round, read)?;
        let deadline_ns = arrival.deadline_ns;
        let lease = self.lease(round.issued_ns, arrival.at_ns, deadline_ns)?;
        let ack = self.ack(&round.request);
        let bytes = ack.encode_to_vec();
        require(bytes.len() <= RPC_LIMIT, Error::Size)?;
        let replies = vec![Transmission {
            at_ns: self.now,
            deadline_ns,
            replay: false,
        }];
        let application = Application {
            lease,
            ack,
            bytes: bytes.clone(),
            replies,
            intakes: Vec::new(),
            matched_ns: None,
        };
        self.rounds
            .last_mut()
            .expect("outstanding round")
            .application = Some(application);
        Ok(Decision::Ack {
            bytes,
            deadline_ns,
            replay: false,
        })
    }

    pub(super) fn reply(&mut self, reply: Reply<'_>) -> Check<Decision> {
        self.authenticate(reply.from, reply.to, reply.binding, true)?;
        let index = self.find_round(reply.request)?;
        let r = &self.rounds[index];
        let ack: LeaseAck = decode(reply.ack)?;
        let application = r.application.as_ref().ok_or(Error::Response)?;
        require(
            ack == self.ack(&r.request)
                && application.bytes == reply.ack
                && application.lease.head == r.head
                && application
                    .replies
                    .iter()
                    .any(|sent| sent.deadline_ns == reply.deadline_ns && sent.at_ns <= self.now),
            Error::Response,
        )?;
        let unresolved = index + 1 == self.rounds.len() && application.matched_ns.is_none();
        if unresolved && self.now >= application.lease.deadline_ns {
            self.stop(Error::Deadline);
        }
        let historical = !unresolved || self.stopped.is_some() || self.now >= reply.deadline_ns;
        let applied = self.rounds[index]
            .application
            .as_mut()
            .expect("checked application");
        applied.intakes.push(Intake {
            at_ns: self.now,
            deadline_ns: reply.deadline_ns,
            historical,
        });
        if historical {
            return Ok(Decision::Historical);
        }
        applied.matched_ns = Some(self.now);
        Ok(Decision::Matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_protobuf_profile_does_not_merge_or_drop_fields() {
        assert_eq!(
            decode::<LeaseRenewal>(&[56, 0]).unwrap().lease_sequence,
            Some(0)
        );
        for raw in [
            &[56, 0, 56, 0][..],
            &[56, 128, 0],
            &[80, 0],
            &[18, 0, 18, 0],
        ] {
            assert_eq!(decode::<LeaseRenewal>(raw), Err(Error::Wire));
        }
        assert_eq!(decode::<LeaseAck>(&vec![0; 4097]), Err(Error::Size));
    }
}
