//! Admission and replay share the same checks. Advance the clock even when
//! another denial takes priority, so a later operation cannot revive it.
use super::*;
use clock::{Dispatch, Notification, Timeline};

pub(super) struct Policy<'a> {
    pub profile: &'a Value,
    pub material: &'a Value,
    pub cancellation: Option<&'a Value>,
    pub consumed: bool,
    pub receipt: Option<&'a Value>,
    pub decided: bool,
}

impl Policy<'_> {
    pub fn gate(&self, prior: &mut Timeline, check: &Value) -> Result<Option<&'static str>> {
        let h = &check["heads"];
        let p = &h["profile"];
        if check.as_object().is_none_or(|m| m.len() != 4)
            || !check["files"].is_boolean()
            || p != self.profile
            || check["generation"]
                != self
                    .cancellation
                    .map_or(json!(0), |v| v["generation"].clone())
        {
            return Err("inconsistent authorization snapshot".into());
        }
        prior.advance(clock::at(check)?);
        if self.cancellation.is_some() {
            return Ok(Some("cancelled"));
        }
        if h["origin_revision"] != p["revision"] || h["derived_revision"] != p["revision"] {
            return Ok(Some("advanced"));
        }
        if h["origin_writer"] != p["origin_writer"] || h["derived_writer"] != p["derived_writer"] {
            return Ok(Some("writer_changed"));
        }
        let m = self.material;
        if !h["sim_ms"].as_u64().is_some_and(|ms| logical(m, ms))
            || h["sim_ms"] != h["derived_sim_ms"]
            || h["sim_ms"] != m["task"]["clock"]["sim_time_ms"]
        {
            return Ok(Some("logical_time"));
        }
        if check["files"] != true {
            return Ok(Some("inputs_changed"));
        }
        Ok((!prior.valid()).then_some(clock::INVALID))
    }

    pub fn receipt_reason(
        &self,
        prior: &mut Timeline,
        consumed: &Timeline,
        dispatch: &Dispatch,
        reason: &'static str,
        check: &Value,
    ) -> Result<&'static str> {
        // Another process can cancel or close a request while Execute is
        // pending. Both sequences precede receipt, but we cannot order those
        // independent operations relative to the dispatcher's deadline read.
        let mut flight = dispatch.replay(consumed, reason != "no_response")?;
        let mut denied = self.gate(prior, check)?;
        if flight.advance(clock::at(check)?).is_none() {
            prior.invalidate();
            denied.get_or_insert(clock::INVALID);
        }
        Ok(if self.decided {
            "after_closure"
        } else if reason == "eligible" {
            denied.unwrap_or("eligible")
        } else {
            reason
        })
    }

    pub fn decision_reason(&self, prior: &mut Timeline, check: &Value) -> Result<Option<String>> {
        let denied = self.gate(prior, check)?;
        let Some(receipt) = self.receipt else {
            if self.consumed {
                return Ok(Some(denied.unwrap_or("unresolved_delivery").into()));
            }
            return Ok(denied.map(str::to_owned));
        };
        let reason = text(receipt, "reason")?;
        if reason != "eligible" {
            return Ok(Some(format!("at_receive.{reason}")));
        }
        Ok(Some(denied.unwrap_or("offered").into()))
    }

    // Called after the tentative SQL and when reading a rolled-back decision.
    // The second gate always starts exactly where the first one finished.
    pub fn rollback_reason(
        &self,
        prior: &mut Timeline,
        tentative: &Value,
        last: &Value,
    ) -> Result<Option<&'static str>> {
        if self.decision_reason(prior, tentative)?.as_deref() != Some("offered") {
            return Err("invalid tentative offer".into());
        }
        self.gate(prior, last)
    }
}

/// Fold committed checks in sequence order, including decisions before late
/// receipts. Keep the starting point of each independent outbound operation.
#[derive(Default)]
pub(super) struct History {
    latest: Option<Timeline>,
    consumed: Option<Timeline>,
    cancelled: Option<Timeline>,
}

impl History {
    pub fn latest(&self) -> Result<&Timeline> {
        self.latest
            .as_ref()
            .ok_or_else(|| "missing issuance clock".into())
    }

    pub fn consumed(&self) -> Result<&Timeline> {
        self.consumed
            .as_ref()
            .ok_or_else(|| "missing consumption clock".into())
    }

    pub fn cancelled(&self) -> Result<&Timeline> {
        self.cancelled
            .as_ref()
            .ok_or_else(|| "missing cancellation clock".into())
    }

    pub fn replay(
        &mut self,
        policy: &Policy<'_>,
        stage: &str,
        b: &Value,
        review: Option<&'static str>,
    ) -> Result<()> {
        let check = &b["check"];
        let mut prior = if stage == "issue" {
            clock::saved::<Window>(&b["window"])?.timeline()
        } else {
            self.latest()?.clone()
        };
        match stage {
            "issue" | "consume" => {
                if policy.gate(&mut prior, check)?.is_some() {
                    return Err("invalid saved issuance or consumption".into());
                }
                if stage == "consume" {
                    self.consumed = Some(prior.clone());
                }
            }
            "receive" => {
                let dispatch = clock::saved::<Dispatch>(&b["dispatch"])?;
                let reason = policy.receipt_reason(
                    &mut prior,
                    self.consumed()?,
                    &dispatch,
                    review.ok_or("missing reviewed response")?,
                    check,
                )?;
                if b["reason"] != reason {
                    return Err("stored receipt disposition differs from original evidence".into());
                }
            }
            "decide" => {
                let reason = if let Some(first) = b.get("tentative") {
                    policy
                        .rollback_reason(&mut prior, first, check)?
                        .ok_or("no reason to roll back offer")?
                        .to_owned()
                } else {
                    policy
                        .decision_reason(&mut prior, check)?
                        .ok_or("still pending")?
                };
                if b["reason"] != reason {
                    return Err("decision inconsistent with receipt or authority".into());
                }
            }
            "cancel" => {
                // Revocation always stands. Only notification needs a budget.
                policy.gate(&mut prior, check)?;
                self.cancelled = Some(prior.clone());
            }
            "cancel_rpc" => {
                let ok = b["acknowledged"]
                    .as_bool()
                    .ok_or("missing cancellation outcome")?;
                let fence = policy.cancellation.ok_or("missing cancellation")?;
                if ok && fence["check"]["files"] != true {
                    return Err("notification for different inputs".into());
                }
                clock::saved::<Notification>(&b["notification"])?.replay(self.cancelled()?, ok)?;
            }
            _ => return Err("unknown journal event".into()),
        }
        self.latest = Some(prior);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
