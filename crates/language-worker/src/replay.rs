use crate::{Control, Job, OUTPUT, RESULT, Result, count, text};
use emo_contracts::{Contracts, Envelope};
use serde_json::Value;

impl Job {
    /// Check a received RPC result against the original fixed Job. Only the
    /// wrapper (including lineage) is reconstructed. The worker_result and
    /// candidate below come from the verified Envelope and exact output bytes.
    pub fn fixed_rpc_outcome(
        &self,
        c: &Contracts,
        control: &Control,
        reply: &Envelope,
        blob: Option<&[u8]>,
    ) -> Result<Value> {
        let result = c.verify_envelope(RESULT, reply)?;
        let status = text(&result["status"])?;
        if (status == "proposed") != blob.is_some() {
            return Err("unexpected or missing candidate".into());
        }
        let candidate = blob.map(|b| c.validate_record(OUTPUT, b)).transpose()?;
        let mut worker = self.result(
            c,
            status,
            candidate.as_ref().map(|a| text(&a["text"])).transpose()?,
            result["error_code"].as_str(),
            count(&result["elapsed_ms"])?,
            control.sim_ms,
        )?;
        worker["worker_result"] = result;
        worker["candidate"] = candidate.unwrap_or(Value::Null);
        worker["candidate_utf8_json"] =
            serde_json::to_value(blob.map(std::str::from_utf8).transpose()?)?;
        self.validate_fixed_result(c, control, &worker)?;
        Ok(worker)
    }

    /// Check an episode report made under one fixed, authorized control.
    /// This does not attest to model execution or apply to a moving RPC clock.
    pub fn validate_fixed_result(
        &self,
        contracts: &Contracts,
        control: &Control,
        worker: &Value,
    ) -> Result<()> {
        self.check(control)?;
        let result =
            contracts.validate_record(RESULT, &serde_json::to_vec(&worker["worker_result"])?)?;
        let status = text(&result["status"])?;
        let elapsed = count(&result["elapsed_ms"])?;
        let reason = result["error_code"].as_str();
        let candidate;
        let generated = if status == "proposed" {
            // Backend checks the strict deadline after recording elapsed_ms.
            if elapsed >= self.budget_ms() {
                return Err("proposal outside the inference budget".into());
            }
            let bytes = text(&worker["candidate_utf8_json"])?.as_bytes();
            candidate = contracts.validate_record(OUTPUT, bytes)?;
            let utterance = text(&candidate["text"])?;
            if utterance.trim() != utterance {
                return Err("untrimmed decoder output".into());
            }
            Some(utterance)
        } else {
            let code = reason
                .filter(|code| !code.trim().is_empty())
                .ok_or("missing terminal error code")?;
            // Backend::finish classifies all other errors (including I/O) as failures.
            let cancelled = matches!(
                code,
                "cancelled"
                    | "stale_attempt_or_dependencies"
                    | "stale_source_state"
                    | "logical_deadline_or_clock"
                    | "logical_clock_regression"
                    | "wall_budget_exceeded"
            );
            if cancelled != (status == "cancelled")
                || (code == "wall_budget_exceeded" && elapsed < self.budget_ms())
            {
                return Err("inconsistent terminal error code or time".into());
            }
            None
        };
        // Rebuild from the only variable observations. This checks the exact
        // candidate JSON string as well as its parsed body, reference and spans.
        let expected = self.result(
            contracts,
            status,
            generated,
            reason,
            elapsed,
            control.sim_ms,
        )?;
        if serde_json::to_vec(worker)? != serde_json::to_vec(&expected)? {
            return Err("worker outcome differs from the authorized job".into());
        }
        Ok(())
    }
}
