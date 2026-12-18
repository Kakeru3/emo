//! Alter a checked positive record and repack it before semantic verification.
//! Require the intended rejection, even if another invariant could also fail.
use super::{
    Branch,
    cycle::State,
    readback::{compare_latent, decode},
    semantics::ContextAt,
    worker::{self, Protocol},
};
use anyhow::{Context, Result, ensure};
use emo_workspace_core::{Frame, hash};
use serde_json::{Value, json};
use trace_export::sha;

fn blob(f: &mut Frame, value: Value) -> Result<String> {
    let key = hash(&value).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    f.blobs.insert(key.clone(), value);
    Ok(key)
}
fn rebind(f: &mut Frame, use_index: usize) -> Result<()> {
    let pass = &f.passes[1];
    let u = &pass.uses[use_index];
    let slots = u
        .input_slots
        .iter()
        .map(|&n| (n, &pass.slots[n as usize].content_ref))
        .collect::<Vec<_>>();
    let value = json!({"implementation":f.format,"pass":2,"consumer":u.consumer,"slots":slots,"local_refs":u.local_refs});
    f.blobs.remove(&u.input_digest);
    f.passes[1].uses[use_index].input_digest = blob(f, value)?;
    Ok(())
}

pub fn state(ctx: &ContextAt<'_>, raw: &[u8], output: &mut Vec<Value>) -> Result<()> {
    let t = ctx.t;
    if !matches!(t, 2 | 301 | 302 | 303) {
        return Ok(());
    }
    type Change = fn(&mut State) -> Result<()>;
    let mut challenge = |name: &str, reason: &str, change: Change| -> Result<()> {
        let mut s = decode(raw)?;
        change(&mut s)?;
        let bytes = postcard::to_allocvec(&s)?;
        ensure!(bytes != raw, "no change in control {name}");
        let changed = decode(&bytes)?;
        let error = ctx
            .check(&changed)
            .err()
            .with_context(|| format!("accepted {name}"))?;
        ensure!(
            error.to_string() == reason,
            "{name} failed at {error} before {reason}"
        );
        output.push(json!({"test":name,"tick":t,"repacked_sha256":sha(&bytes),"rejection":reason}));
        Ok(())
    };
    if t == 2 {
        challenge("double fatigue", "body integration", |s| {
            s.body.fatigue += 0.1 * (0.2 / 12. / 3600. - 0.5 / 900.);
            Ok(())
        })?;
        challenge("double impulse", "relevance integration", |s| {
            let u = s.update.as_mut().context("update")?;
            u.deliveries[0].impulse[1] *= 2.;
            u.after[1] += 0.05;
            s.relevance.values = u.after;
            Ok(())
        })?;
        challenge("credit evidence", "evidence mismatch", |s| {
            let mut core = postcard::to_allocvec(&s.frame.core)?;
            let pin = s.frame.input_sha256.as_deref().context("input")?;
            let at = core
                .windows(64)
                .position(|w| w == pin.as_bytes())
                .context("missing record pin")?;
            core[at..at + 64].fill(b'0');
            s.frame.core = postcard::from_bytes(&core)?;
            Ok(())
        })?;
        challenge("credited axis cursor", "credit authority", |s| {
            let mut core = postcard::to_allocvec(&s.frame.core)?;
            let length = postcard::to_allocvec(s.frame.core.ledger())?.len();
            // Single credited outcome, final map ends in its eight axis flags.
            ensure!(
                core[length - 8..length] == [1, 0, 0, 0, 0, 0, 0, 0],
                "wrong ledger schema"
            );
            core[length - 8] = 0;
            s.frame.core = postcard::from_bytes(&core)?;
            Ok(())
        })?;
    }
    if t == 301 {
        challenge("seventeen slots", "slot capacity", |s| {
            let slots = &mut s.frame.workspace.passes[0].slots;
            while slots.len() < 17 {
                let mut slot = slots[0].clone();
                slot.id = slots.len() as u8;
                slots.push(slot);
            }
            Ok(())
        })?;
        challenge("third pass", "pass capacity", |s| {
            let p = &mut s.frame.workspace.passes;
            let mut third = p[1].clone();
            third.index = 3;
            p.push(third);
            Ok(())
        })?;
        challenge("pass time", "pass structure", |s| {
            s.frame.workspace.passes[1].sim_ms += 100;
            Ok(())
        })?;
        challenge("wrong profile", "workspace clock or lineage", |s| {
            let f = &mut s.frame.workspace;
            f.passes.pop();
            f.profile = emo_workspace_core::Profile::OnePass;
            Ok(())
        })?;
        challenge("redirected action input", "consumer binding", |s| {
            let f = &mut s.frame.workspace;
            f.passes[1].uses[3].input_slots = vec![1];
            rebind(f, 3)
        })?;
        challenge("rehashed recall and consumers", "slot binding", |s| {
            let f = &mut s.frame.workspace;
            let old = f.passes[1].slots[2].content_ref.clone();
            let mut value = f.blobs.get(&old).context("memory")?.clone();
            value["episode"]["delta"] = json!(2);
            let key = blob(f, value)?;
            f.passes[1].slots[2].content_ref = key;
            rebind(f, 2)?;
            rebind(f, 3)?;
            Ok(())
        })?;
        challenge("rehashed prediction", "prediction", |s| {
            let f = &mut s.frame.workspace;
            let old = &f.passes[1].uses[2].output_ref;
            let mut value = f.blobs.remove(old).context("prediction")?;
            value["next_energy_if_recalled_effect_repeats"] = json!(503);
            f.passes[1].uses[2].output_ref = blob(f, value)?;
            Ok(())
        })?;
    }
    if t == 302 {
        challenge("recall cursor loss", "impulse cursor", |s| {
            s.relevance.applied.remove(1);
            Ok(())
        })?;
        challenge("adopt expired", "expired assessment", |s| {
            s.result.as_mut().context("assessment")?.eligible = true;
            Ok(())
        })?;
    }
    if t == 303 {
        challenge("altered replay binding", "wrong submitted credit", |s| {
            s.submitted.as_mut().context("submission")?.1.episode_ref = "episode-input-302".into();
            Ok(())
        })?;
        challenge("second decay", "relevance integration", |s| {
            let u = s.update.as_mut().context("update")?;
            u.after[1] = u.rho[1] * u.after[1] + (1. - u.rho[1]) * u.continuous;
            s.relevance.values[1] = u.after[1];
            Ok(())
        })?;
    }
    if t == 301 {
        let mut s = decode(raw)?;
        let original = decode(raw)?;
        s.frame.latent.h[0][0] += 0.01;
        let error = compare_latent(&original.frame.latent, &s.frame.latent)
            .err()
            .context("accepted extra latent change")?;
        ensure!(
            error.to_string().starts_with("latent or pool mismatch"),
            "unexpected latent control"
        );
        output.push(json!({"test":"extra latent change","tick":t,"repacked_sha256":sha(&postcard::to_allocvec(&s)?),"rejection":error.to_string()}));
    }
    Ok(())
}

pub fn protocol(branches: [Branch<'_>; 2], valid: &Protocol, out: &mut Vec<Value>) -> Result<()> {
    valid.check(branches)?;
    let scope = branches[0];
    let reply = &valid.workers[0].reply;
    let original = &reply.request;
    for (name, ms, energy, expired, changed) in [
        ("fresh", 1000, 500, false, false),
        ("expired", 1001, 500, true, false),
        ("dependency", 500, 501, false, true),
    ] {
        let v = worker::assess(scope, original, reply, ms, energy)?;
        ensure!(
            v.expired == expired
                && v.dependency_changed == changed
                && v.eligible == (!expired && !changed),
            "assessment control"
        );
        out.push(json!({"test":name,"assessment":v}));
    }
    for (name, reason) in [
        ("early release", "worker order"),
        ("task", "worker protocol binding"),
        ("expiry", "worker protocol binding"),
        ("cross branch", "worker protocol binding"),
        ("effect", "prediction value"),
    ] {
        let mut p = valid.clone();
        let x = &mut p.workers[0];
        match name {
            "early release" => x.release.sent_ns = p.start_ns,
            "task" => x.reply.request.task = "other".into(),
            "expiry" => x.reply.request.deadline_ms = 60_000,
            "cross branch" => x.reply.request.branch = branches[1].name.into(),
            _ => x.reply.candidate += 1,
        }
        x.claim.payload = serde_json::to_vec(&x.reply.request)?;
        let request_sha = sha(&x.claim.payload);
        x.reply.request_sha256 = request_sha.clone();
        x.ready.request_sha256 = request_sha.clone();
        x.release.request_sha256 = request_sha;
        x.reply.release_sha256 = worker::digest(&x.release)?;
        let error = p
            .check(branches)
            .err()
            .context("accepted invalid exchange")?;
        ensure!(
            error.to_string() == reason,
            "wrong protocol refusal {error}"
        );
        out.push(json!({"test":name,"rejection":reason,"repacked_sha256":worker::digest(&p)?}));
    }
    Ok(())
}
