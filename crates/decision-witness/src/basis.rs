use super::model::*;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub fn action_kind(e: &Original) -> &str {
    e.event.action["type"].as_str().unwrap_or("")
}
pub fn native(e: &Event) -> Result<Statement> {
    Ok(serde_json::from_value(e.action.clone())?)
}
pub fn proposal(
    a: &Archive,
    e: &Original,
    seen: &[Original],
    historical: bool,
) -> Result<BasisForProposal> {
    if !historical {
        let Statement::Proposal {
            parent_ref,
            original_terms,
            proposed_terms,
            roster: named,
            policy,
        } = native(&e.event)?
        else {
            anyhow::bail!("target is not a proposal")
        };
        let c = a.charter.as_ref().context("missing native charter")?;
        let parties = roster(&c.roster)?;
        let bound = parties == roster(&named)?
            && parent_ref == c.parent_ref
            && original_terms == c.original_terms
            && parties.contains(&e.event.actor)
            && (e.event.origin == "direct_statement"
                || (e.event.origin == "own_send_receipt" && e.event.actor == a.scope.agent_id));
        return Ok(BasisForProposal {
            parties,
            terms: json!({"parent_ref":parent_ref,"original_terms":original_terms,"proposed_terms":proposed_terms,"proposed_roster":named}),
            policy,
            reason: (!bound).then(|| "proposal charter, roster or source unbound".into()),
        });
    }
    let p = &e.event.action;
    ensure!(
        p["type"] == "propose",
        "target is not a historical proposal"
    );
    let named: Vec<String> = serde_json::from_value(p["required_authorizers"].clone())?;
    let parties = roster(&named)?;
    let offers: Vec<_> = seen
        .iter()
        .filter(|item| action_kind(item) == "offer" && item.revision < e.revision)
        .collect();
    let mut parent = Value::Null;
    let mut bound = false;
    if let [record] = offers.as_slice() {
        let o = &record.event.action["offer"];
        let counterparties: Vec<String> = serde_json::from_value(o["counterparties"].clone())?;
        let required: Vec<String> = serde_json::from_value(o["required_authorizers"].clone())?;
        let promisor = o["promisor"].as_str().context("missing promisor")?;
        let actual: BTreeSet<_> = counterparties
            .iter()
            .map(String::as_str)
            .chain([promisor])
            .collect();
        let signed = seen.iter().any(|r| {
            r.revision < e.revision
                && r.event.actor == promisor
                && r.event.origin == "agent_observation"
                && action_kind(r) == "respond_to_offer"
                && r.event.action["offer_event"] == record.event.event_id
                && r.event.action["terms"] == o["terms"]
                && r.event.action["vote"] == "assent"
        });
        parent = json!({"offer_event":record.event.event_id,"sha256":record.digest,"original_terms":o["terms"],"parties":actual});
        bound = signed
            && p["base_revision"] == 1
            && parties == roster(&required)?
            && parties.iter().all(|s| actual.contains(s.as_str()))
            && actual.contains(e.event.actor.as_str())
            && e.event.origin == "own_send_receipt";
    }
    Ok(BasisForProposal {
        parties,
        terms: json!({"parent":parent,"base_revision":p["base_revision"],"change":p["change"],"proposed_roster":named}),
        policy: None,
        reason: (!bound).then(|| "historical original acceptance, roster or parent unbound".into()),
    })
}
pub fn ballot(
    orig: &Original,
    p: &Original,
    b: &BasisForProposal,
    historical: bool,
) -> Result<(Option<Ballot>, &'static str)> {
    let e = &orig.event;
    let (subject, vote) = if historical {
        let a = &e.action;
        if a["type"] != "respond" || a["proposal_event"] != p.event.event_id {
            return Ok((None, "other evidence"));
        }
        if a["base_revision"] != p.event.action["base_revision"]
            || a["change"] != p.event.action["change"]
        {
            return Ok((None, "different parent or terms"));
        }
        if e.origin != "agent_observation" {
            return Ok((None, "not a witnessed direct position"));
        }
        (
            e.actor.clone(),
            serde_json::from_value::<Vote>(a["vote"].clone())?,
        )
    } else {
        let Statement::Position {
            proposal_sha256,
            principal,
            vote,
        } = native(e)?
        else {
            return Ok((None, "other evidence"));
        };
        if proposal_sha256 != p.digest {
            return Ok((None, "other proposal digest"));
        }
        if e.origin != "direct_statement" {
            return Ok((None, "not a witnessed direct position"));
        }
        (principal, vote)
    };
    if subject != e.actor {
        return Ok((None, "unsupported representation of another party"));
    }
    if !b.parties.contains(&e.actor) {
        return Ok((None, "outside registered roster"));
    }
    if e.occurred.before(p.event.occurred) {
        return Ok((None, "inconsistent proposal-reference chronology"));
    }
    if b.reason.is_some() {
        return Ok((None, "unbound proposal"));
    }
    Ok((
        Some(Ballot {
            actor: e.actor.clone(),
            id: e.event_id.clone(),
            clock: e.occurred,
            vote,
        }),
        "direct position",
    ))
}
