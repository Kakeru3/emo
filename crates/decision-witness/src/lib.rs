mod basis;
mod model;
mod solver;
use anyhow::{Context, Result, bail, ensure};
use basis::{action_kind, ballot, native, proposal};
use json_event_parser::{JsonEvent, SliceJsonParser};
use model::*;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const DOMAIN: &[u8] = b"emo.decision-witness.event.v1\0";
pub const VERSION: &str = "emo.decision-witness.projection.v1";
pub fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub fn signed_bytes(raw: &[u8]) -> Vec<u8> {
    [DOMAIN, raw].concat()
}
pub enum Knowledge {
    At(u64),
    Decision(u64),
}
pub struct Query<'a> {
    pub agent: &'a str,
    pub branch: &'a str,
    pub body: Option<u64>,
    pub proposal: &'a str,
    pub knowledge: Knowledge,
}
fn unique_json(bytes: &[u8]) -> Result<()> {
    let mut objects: Vec<BTreeSet<String>> = Vec::new();
    for item in SliceJsonParser::new(bytes) {
        match item? {
            JsonEvent::StartObject => {
                ensure!(objects.len() < 64, "input nesting exceeds budget");
                objects.push(BTreeSet::new());
            }
            JsonEvent::ObjectKey(name) => ensure!(
                objects
                    .last_mut()
                    .context("invalid object")?
                    .insert(name.into_owned()),
                "duplicate JSON member"
            ),
            JsonEvent::EndObject => {
                objects.pop();
            }
            _ => {}
        }
    }
    Ok(())
}
fn verified(a: &Archive, r: &Receipt, historical: bool) -> Result<Original> {
    let raw = r.event.get().as_bytes();
    let digest = sha(raw);
    let event: Event = serde_json::from_slice(raw)?;
    ensure!(
        event.scope == a.scope
            && id(&event.event_id)
            && id(&event.actor)
            && id(&event.evidence_ref)
            && event.occurred.le(r.received),
        "invalid event scope, source identity or occurrence clock at receipt {}",
        r.revision
    );
    if historical {
        ensure!(
            r.proof.is_none(),
            "unexpected native signature in historical report"
        );
    } else {
        let proof = r.proof.as_ref().context("missing participant signature")?;
        ensure!(proof.sha256 == digest, "wrong event byte digest");
        let key = a
            .keys
            .as_ref()
            .and_then(|keys| keys.get(&event.actor))
            .context("unregistered speaker")?;
        UnparsedPublicKey::new(&ED25519, hex::decode(key)?)
            .verify(&signed_bytes(raw), &hex::decode(&proof.ed25519)?)
            .map_err(|_| anyhow::anyhow!("invalid participant signature"))?;
        if let Statement::Observation {
            subject_ref,
            description,
        } = native(&event)?
        {
            ensure!(
                id(&subject_ref) && !description.is_empty(),
                "unbound observation"
            );
        }
    }
    Ok(Original {
        event,
        digest,
        revision: r.revision,
    })
}
struct SelectedDecision {
    original: Original,
    report: Value,
}

fn cutoff(a: &Archive, q: &Query<'_>, legacy: bool) -> Result<(u64, Option<SelectedDecision>)> {
    let rev = match q.knowledge {
        Knowledge::At(n) => return Ok((n, None)),
        Knowledge::Decision(n) => n,
    };
    let r = a
        .receipts
        .get(usize::try_from(
            rev.checked_sub(1).context("invalid decision receipt")?,
        )?)
        .context("unknown decision receipt")?;
    let d = verified(a, r, legacy)?;
    let e = &d.event;
    ensure!(
        rev == r.revision && e.actor == a.scope.agent_id && e.origin == "decision_trace",
        "not the individual's decision receipt"
    );
    let mut received = None;
    for (i, row) in a.receipts[..rev as usize].iter().enumerate() {
        ensure!(
            row.revision == i as u64 + 1
                && received.is_none_or(|clock: Clock| clock.le(row.received)),
            "invalid receipt chronology before decision"
        );
        received = Some(row.received);
    }
    let (read, candidates, selected, answer, terms_revision, signed_readset) = if legacy {
        ensure!(action_kind(&d) == "decide", "not a historical decision");
        let t = &e.action;
        (
            t["read_revision"]
                .as_u64()
                .context("decision read revision")?,
            serde_json::from_value(t["candidates"].clone())?,
            t["selected_action"]
                .as_str()
                .context("selected action")?
                .to_string(),
            Value::Null,
            t["terms_revision"].clone(),
            None,
        )
    } else {
        let Statement::Decision {
            read_revision,
            readset_sha256,
            candidates,
            selected_action,
            archived_answer,
        } = native(e)?
        else {
            bail!("not a decision")
        };
        (
            read_revision,
            candidates,
            selected_action,
            archived_answer.unwrap_or(Value::Null),
            Value::Null,
            Some(readset_sha256),
        )
    };
    ensure!(
        read < rev
            && candidates
                .iter()
                .all(|c| id(&c.action_id) && id(&c.forecast_ref))
            && candidates
                .iter()
                .map(|c| &c.action_id)
                .collect::<BTreeSet<_>>()
                .len()
                == candidates.len()
            && candidates
                .iter()
                .any(|c| c.action_id == selected && c.feasible),
        "invalid archived decision readset or alternatives"
    );
    if read > 0 {
        ensure!(
            a.receipts[(read - 1) as usize].received.le(e.occurred),
            "decision precedes its known readset"
        );
    }
    let report = json!({"receipt_revision":rev,"event_id":e.event_id,"event_sha256":d.digest,"received":r.received,"occurred":e.occurred,"read_revision":read,"signed_readset_sha256":signed_readset,"recorded_terms_revision":terms_revision,"selected_action":selected,"candidates":candidates,"archived_answer":answer});
    Ok((
        read,
        Some(SelectedDecision {
            original: d,
            report,
        }),
    ))
}

#[derive(Default)]
struct Identities {
    events: BTreeMap<String, String>,
    evidence: BTreeMap<String, String>,
}
impl Identities {
    fn record(&mut self, original: &Original) -> Result<bool> {
        let event = &original.event;
        let previous = self
            .events
            .insert(event.event_id.clone(), original.digest.clone());
        ensure!(
            previous.as_ref().is_none_or(|v| v == &original.digest),
            "conflicting bytes for event identity"
        );
        ensure!(
            self.evidence
                .insert(event.evidence_ref.clone(), original.digest.clone())
                .is_none_or(|v| v == original.digest),
            "conflicting evidence reference"
        );
        Ok(previous.is_some())
    }
}
fn budget(reason: &str) -> Value {
    json!({"status":"unassessed_budget","reason":reason,"alternatives":null,"mutual_assent":null,"effective_boundaries":null})
}
pub fn project(bytes: &[u8], pin: &str, q: Query<'_>) -> Result<Value> {
    ensure!(
        bytes.len() <= MAX_BYTES,
        "unassessed_budget: archive byte bound"
    );
    ensure!(sha(bytes) == pin, "case SHA-256 mismatch");
    unique_json(bytes)?;
    let a: Archive = serde_json::from_slice(bytes)?;
    ensure!(
        a.format_version == 1
            && id(q.proposal)
            && a.scope.agent_id == q.agent
            && a.scope.branch_id == q.branch
            && a.scope.body_generation == q.body,
        "wrong case version or requested individual scope"
    );
    let historical = match a.kind.as_str() {
        "commitment_journal" => {
            ensure!(
                a.base_design.as_deref() == Some("emotion-ai-2026-12-08-v2")
                    && a.scope.body_generation.is_none()
                    && a.keys.is_none()
                    && a.charter.is_none(),
                "wrong historical profile"
            );
            true
        }
        "decision_witness_case" => {
            ensure!(
                a.base_design.is_none() && a.scope.body_generation.is_some(),
                "missing native body generation"
            );
            let keys = a.keys.as_ref().context("missing native keys")?;
            let charter = a.charter.as_ref().context("missing original charter")?;
            let parties = roster(&charter.roster)?;
            ensure!(
                id(&charter.parent_ref)
                    && keys.contains_key(q.agent)
                    && keys
                        .iter()
                        .all(|(id_, key)| id(id_) && hex::decode(key).is_ok_and(|k| k.len() == 32))
                    && keys
                        .values()
                        .map(|k| k.to_ascii_lowercase())
                        .collect::<BTreeSet<_>>()
                        .len()
                        == keys.len()
                    && parties.iter().all(|id| keys.contains_key(id)),
                "invalid original roster/key bindings"
            );
            false
        }
        _ => bail!("unsupported archive"),
    };
    ensure!(
        [
            &a.scope.agent_id,
            &a.scope.branch_id,
            &a.scope.run_id,
            &a.scope.world_id,
            &a.scope.world_boot_id,
            &a.scope.commitment_id
        ]
        .into_iter()
        .all(|x| id(x)),
        "invalid scoped identifier"
    );
    // The command has a single immutable input. A later disclosure can change
    // that file's pin, but cannot enter an earlier receipt prefix.
    let (read, decision) = cutoff(&a, &q, historical)?;
    ensure!(read <= a.receipts.len() as u64, "unknown receipt revision");
    let summary = |mode: &str, selected: Option<&Value>, view: Value| json!({"format":VERSION,"case_sha256":pin,"scope":a.scope,"mode":mode,"read_revision":read,"decision":selected,"projection":view});
    if read > 256
        || a.charter.as_ref().is_some_and(|c| c.roster.len() > 64)
        || a.keys.as_ref().is_some_and(|k| k.len() > 128)
    {
        return Ok(summary(
            "unassessed_prefix",
            None,
            budget("receipt, roster or key bound"),
        ));
    }
    let mut originals = Vec::new();
    let mut identities = Identities::default();
    let mut lineage = Vec::new();
    let mut receipt_ids = Vec::new();
    let mut previous = None;
    for (i, r) in a.receipts.iter().take(read as usize).enumerate() {
        ensure!(
            r.revision == i as u64 + 1 && previous.is_none_or(|p: Clock| p.le(r.received)),
            "invalid receipt order"
        );
        previous = Some(r.received);
        let original = verified(&a, r, historical)?;
        let e = &original.event;
        receipt_ids.push((r.revision, r.received, original.digest.clone()));
        let duplicate = identities.record(&original)?;
        lineage.push(json!({"revision":r.revision,"received":r.received,"occurred":e.occurred,"actor":e.actor,"origin":e.origin,"evidence_ref":e.evidence_ref,"event_id":e.event_id,"event_sha256":original.digest,"action":e.action,"duplicate":duplicate}));
        if !duplicate {
            originals.push(original);
        }
    }
    let readset = sha(&serde_json::to_vec(&(
        VERSION,
        &a.scope,
        &a.keys,
        &a.charter,
        &receipt_ids,
    ))?);
    if let Some(selected) = &decision {
        identities.record(&selected.original)?;
        if !historical {
            ensure!(
                selected.report["signed_readset_sha256"] == readset,
                "decision signature binds a different receipt prefix"
            );
        }
    }
    let mode = if historical {
        "historical_reported_unverified"
    } else {
        "verified_direct_statements"
    };
    let summarize = |view| summary(mode, decision.as_ref().map(|d| &d.report), view);
    let Some(target) = originals.iter().find(|e| e.event.event_id == q.proposal) else {
        return Ok(summarize(
            json!({"status":"proposal_not_received","proposal_id":q.proposal,"readset_sha256":readset,"lineage":lineage}),
        ));
    };
    let b = proposal(&a, target, &originals, historical)?;
    let mut votes = Vec::new();
    let mut roles = BTreeMap::new();
    let mut inconsistent = false;
    for o in &originals {
        let (v, role) = ballot(o, target, &b, historical)?;
        roles.insert(&o.event.event_id, role);
        if let Some(v) = v {
            votes.push(v)
        }
        inconsistent |= role == "inconsistent proposal-reference chronology";
    }
    let base = json!({"proposal_id":q.proposal,"proposal_sha256":target.digest,"terms":b.terms,"registered_parties":b.parties,"timing_policy":b.policy,"readset_sha256":readset,"roles":roles,"lineage":lineage});
    let result = if b.reason.is_some() || inconsistent {
        json!({"status":"unresolved_binding","reason":b.reason.unwrap_or_else(||"inconsistent signed causal reference".into()),"alternatives":null,"effective_boundaries":null})
    } else if b.parties.len() > 64 {
        budget("roster bound")
    } else if let Some(r) = solver::enumerate(&b.parties, &votes) {
        let formed = r
            .alternatives
            .iter()
            .filter(|a| a.first_concurrence.is_some())
            .count();
        let mutual = if formed == 0 {
            "not_witnessed"
        } else if formed == r.alternatives.len() {
            "all_orders"
        } else {
            "some_orders"
        };
        let has_policy = !historical && b.policy.as_deref() == Some(POLICY);
        let effective = has_policy.then(|| {
            r.alternatives
                .iter()
                .map(|a| a.first_concurrence.as_ref())
                .collect::<BTreeSet<_>>()
        });
        json!({"status":"complete","extensions":r.extensions,"nodes":r.nodes,"alternatives":r.alternatives,"mutual_assent":mutual,
            "effective_boundaries":effective,"effective_basis":if has_policy{"direct signatures on explicit first-concurrence convention"}else{"unknown policy or historical authority"}})
    } else {
        budget("exact order/alternative search bound")
    };
    let mut view = base;
    view.as_object_mut()
        .unwrap()
        .extend(result.as_object().unwrap().clone());
    let output = summarize(view);
    if serde_json::to_vec(&output)?.len() > 4 * 1024 * 1024 {
        return Ok(summarize(budget("output byte bound")));
    }
    Ok(output)
}

/// Attach a separately pinned operator archive. Old output remains verbatim
/// source evidence regardless of the present projection's conclusions.
pub fn attach_historical(output: &mut Value, bytes: &[u8], pin: &str) -> Result<()> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Prior {
        format: String,
        case_sha256: String,
        readset_sha256: String,
        read_revision: u64,
        scope: Scope,
        answer_sha256: String,
        answer_utf8: String,
    }
    ensure!(
        bytes.len() <= MAX_BYTES && sha(bytes) == pin,
        "historical envelope pin mismatch"
    );
    unique_json(bytes)?;
    let p: Prior = serde_json::from_slice(bytes)?;
    ensure!(
        output["mode"] == "historical_reported_unverified"
            && p.format == "historical_commitment_view.v1"
            && output["case_sha256"] == p.case_sha256
            && output["projection"]["readset_sha256"] == p.readset_sha256
            && output["read_revision"] == p.read_revision
            && output["scope"] == serde_json::to_value(&p.scope)?
            && sha(p.answer_utf8.as_bytes()) == p.answer_sha256,
        "historical view is not bound to this exact readset"
    );
    unique_json(p.answer_utf8.as_bytes())?;
    let old: Value = serde_json::from_str(&p.answer_utf8)?;
    ensure!(
        old["scope"] == output["scope"] && old["read_revision"] == p.read_revision,
        "historical answer scope or revision mismatch"
    );
    output["archived_view"] = json!({"source":"operator_pinned_historical_output","envelope_sha256":pin,"raw_sha256":p.answer_sha256,"raw_utf8":p.answer_utf8});
    ensure!(
        serde_json::to_vec(output)?.len() <= 4 * 1024 * 1024,
        "unassessed_budget: combined output byte limit"
    );
    Ok(())
}
