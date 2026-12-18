//! Pure replay, independent of the process launcher. No mutating Store API.
use super::*;

fn token(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn registration(reg: &Registration) -> Result<()> {
    let [measured, control] = &reg.plans;
    ensure!(
        reg.description == description()
            && token(&reg.id)
            && reg.owner.pid > 1
            && !reg.owner.host.is_empty()
            && !reg.domain.is_empty()
            && measured.measured
            && !control.measured
            && measured.port != control.port
            && measured.image.len() == 64
            && measured.image != CONTROL
            && reg.build["instrumented_sha256"] == measured.image
            && control.image == CONTROL
            && reg.build["control_sha256"] == CONTROL,
        "registration"
    );
    let mut tokens = BTreeSet::from([&reg.id]);
    for plan in &reg.plans {
        ensure!(
            plan.port > 0
                && token(&plan.world)
                && token(&plan.boot)
                && tokens.insert(&plan.world)
                && tokens.insert(&plan.boot)
                && plan.cases.iter().map(|(c, _)| *c).collect::<Vec<_>>() == plan.cases(),
            "registered cases"
        );
        for (_, nonce) in &plan.cases {
            ensure!(token(nonce) && tokens.insert(nonce), "nonce conflict");
        }
    }
    Ok(())
}

// The actor stamps the deadline before sending its request. The parent
// observes the request after receipt and only then opens admission.
fn permit(
    durable_ms: u64,
    request_ms: u64,
    until_ms: u64,
    release: Option<(u64, u64)>,
) -> Result<()> {
    let start = until_ms
        .checked_sub(600)
        .ok_or_else(|| eyre!("local permit or E"))?;
    ensure!((durable_ms..=request_ms).contains(&start), "permit start");
    if let Some((finished_ms, delay)) = release {
        // The child sleeps after enqueue, independently of the parent's
        // close transaction. That transaction can still be in progress.
        ensure!(
            start
                .checked_sub(finished_ms)
                .is_some_and(|elapsed| elapsed >= delay),
            "early release request"
        );
    }
    Ok(())
}

#[test]
fn permit_window_includes_boundary_and_delayed_parent() {
    assert!(permit(100, 103, 700, None).is_ok());
    assert!(permit(100, 103, 703, None).is_ok());
    assert!(permit(100, 103, 704, None).is_err());
    assert!(permit(100, 103, 699, None).is_err());
    assert!(permit(0, 0, 599, None).is_err());
    let release = Some((110, 380));
    assert!(permit(100, 600, 1090, release).is_ok());
    assert!(permit(100, 600, 1089, release).is_err());
    assert!(permit(100, 600, 1090, Some((u64::MAX, 380))).is_err());
}

// Missing readings stay missing. A recorded death, out-of-range carrier
// or impossible count cannot describe a normal sample, even in setup/post.
fn sample(r: &Reading, previous: Option<&Reading>) -> Result<()> {
    let h = &r.hud;
    let seen = |n| h.login.is_some_and(|login| login < n && n <= h.watermark);
    ensure!(
        h.hp.is_none_or(|(n, hp)| seen(n) && hp.is_finite() && hp > 0.)
            && h.hud.is_some() == h.food_changed.is_some()
            && h.food_changed.is_none_or(seen)
            && h.hud.is_none_or(|(n, hp, _, _)| h.food().is_some()
                && h.hp
                    .is_some_and(|(p, value)| p > n || (p == n && value == hp))),
        "contradictory body evidence"
    );
    if let Some(prior) = previous.map(|r| &r.hud) {
        // These fields only change on new packets. With no login or
        // respawn they cannot disappear or revise an earlier carrier.
        let e = prior.watermark;
        ensure!(
            (h.hp == prior.hp || h.hp.is_some_and(|(p, _)| p > e))
                && (h.hud == prior.hud || h.hud.is_some_and(|(p, ..)| p > e))
                && ((h.food_changed == prior.food_changed && h.food() == prior.food())
                    || h.food_changed.is_some_and(|p| p > e)),
            "stale body carrier"
        );
    }
    ensure!(
        r.ecs_slots.len() == 46
            && r.slots.as_ref().is_none_or(|s| s.len() == 46)
            && h.ordinary_use_signals.len() <= 16
            && h.ordinary_use_signals.iter().all(|(p, _)| seen(*p)),
        "sample counts or carrier"
    );
    // Both snapshots are indexed independently. Their contents may differ
    // and the receiver may have no complete inventory snapshot.
    for slots in std::iter::once(&r.ecs_slots).chain(&r.slots) {
        ensure!(
            slots
                .iter()
                .enumerate()
                .all(|(i, stack)| usize::from(stack.slot) == i),
            "sample slot index"
        );
    }
    Ok(())
}

fn attempt(a: &Attempt) -> Result<()> {
    let case = a.assignment.case;
    let instructions = a.assignment.instructions(&a.pre)?;
    sample(&a.pre, None)?;
    let c = &a.commit;
    ensure!(
        a.before.stamp_ms <= a.pre.hud.stamp_ms
            && a.pre.hud.stamp_ms <= a.connected.stamp_ms
            && a.connected.stamp_ms <= c.durable_ms
            && c.durable_ms <= a.end.post.hud.stamp_ms
            && a.end.post.hud.stamp_ms <= a.departed_ms
            && a.departed_ms - a.before.stamp_ms <= 45_000
            && instructions.len() == a.actions.len()
            && c.admissions.len() == a.actions.len(),
        "session chronology"
    );
    let mut previous = c.durable_ms;
    let mut last_sample = &a.pre;
    let mut events = vec![];
    for ((op, action), bound) in instructions.iter().zip(&a.actions).zip(&c.admissions) {
        ensure!(
            bound.id == op.id
                && previous <= bound.request_ms
                && bound.request_ms <= bound.permit_ms
                && bound.permit_ms <= action.admitted_ms
                && action.finished_ms <= bound.closed_ms
                && bound.closed_ms <= a.end.post.hud.stamp_ms,
            "admission chronology"
        );
        let release = if op.release {
            let delay = op.release_after_ms.ok_or_else(|| eyre!("release time"))?;
            let first = &a.actions[0];
            ensure!(
                action
                    .at
                    .hud
                    .stamp_ms
                    .checked_sub(first.finished_ms)
                    .is_some_and(|ms| ms >= delay)
                    && action.e >= first.e,
                "release not bound"
            );
            Some((first.finished_ms, delay))
        } else {
            None
        };
        permit(c.durable_ms, bound.request_ms, action.until_ms, release)?;
        action.check(op)?;
        sample(&action.at, Some(last_sample))?;
        last_sample = &action.at;
        previous = bound.closed_ms;
        events.extend_from_slice(&action.events);
    }
    a.end.post.follows(&a.pre)?;
    sample(&a.end.post, Some(last_sample))?;
    ensure!(
        a.end.events == events
            && a.actions
                .last()
                .is_none_or(|last| a.end.post.hud.watermark >= last.e
                    && a.end
                        .post
                        .hud
                        .stamp_ms
                        .checked_sub(last.finished_ms)
                        .is_some_and(|ms| ms >= 3600)),
        "post use continuity"
    );
    ensure!(
        !case.sends() || a.end.post.hud.same_body(&a.pre.hud),
        "unrelated post"
    );
    Ok(())
}

fn number(row: &Value, key: &str) -> Result<u64> {
    row[key]
        .as_u64()
        .ok_or_else(|| eyre!("missing observer {key}"))
}

/// Validate exactly the registered series. The route never uses a HUD delta,
/// ACK, clock threshold or advancement as a substitute for an actual branch.
fn observations(plan: &Plan, w: &World) -> Result<()> {
    if !plan.measured {
        ensure!(
            w.observer.is_none() && w.messages.is_empty(),
            "unexpected control observer"
        );
        return Ok(());
    }
    ensure!(
        w.observer.is_some_and(|n| n > 0) && w.messages.len() == 16,
        "missing observer record"
    );
    let mut codes = BTreeSet::new();
    let mut connection = None;
    let mut last_rx = 0;
    let mut tick = 0;
    let mut event_ms = w.launched_ms;
    let mut discovery = w.launched_ms;
    for (index, packet) in w.messages.iter().enumerate() {
        ensure!(
            packet.sender > 1
                && packet.sender as u32 == w.server.pid
                && packet.uid == w.server.uid
                && packet.body.len() <= 4096,
            "observer issuer"
        );
        let row: Value = unique::decode(packet.body.as_bytes())?;
        let ms = number(&row, "ms")?;
        ensure!(
            row["v"] == 1
                && row["pid"] == w.server.pid
                && row["n"] == index + 1
                && event_ms <= ms
                && ms <= packet.observed_ms
                && discovery <= packet.observed_ms
                && packet.observed_ms <= w.stopped_ms,
            "observer order"
        );
        event_ms = ms;
        discovery = packet.observed_ms;
        let mut expected = json!({"v":1,"pid":w.server.pid,"n":index+1,"ms":ms});
        if index == 15 {
            expected["kind"] = json!("end");
            ensure!(
                ms >= w.stopping_ms && row == expected,
                "observer termination"
            );
            continue;
        }
        let session = &w.attempts[2 + index / 5];
        // This same parent drains the socket between attempts or at
        // shutdown. Do not assume that a packet reached the first drain.
        ensure!(
            packet.observed_ms >= session.departed_ms
                && !w
                    .attempts
                    .iter()
                    .any(|a| a.before.stamp_ms < packet.observed_ms
                        && packet.observed_ms < a.departed_ms),
            "observer discovery"
        );
        let case = session.assignment.case;
        let interrupted = case == Case::Interrupt;
        let step = index % 5;
        let kind = [
            "marker",
            "use",
            "active",
            if interrupted { "release" } else { "complete" },
            "clear",
        ][step];
        let (_, peer) =
            session
                .connected
                .validate(w.server.pid, plan.port, Some(session.process.pid))?;
        let current = number(&row, "connection")?;
        if step == 0 {
            ensure!(codes.insert(current), "reused server connection");
            connection = Some(current);
        } else {
            ensure!(connection == Some(current), "connection changed");
        }
        ensure!(
            row["peer"] == peer
                && row["uuid"] == session.pre.uuid
                && row["entity"] == session.pre.entity
                && row["nonce"] == session.assignment.nonce,
            "server identity"
        );
        let time = number(&row, "tick")?;
        ensure!(time >= tick && row["kind"] == kind, "branch order");
        // In the pinned, unfrozen world, inbound handling starts use before
        // world_age advances. Completion runs in a later player tick.
        // Release is inbound too. Clock milliseconds can coincide.
        ensure!(kind != "complete" || time > tick, "completion tick order");
        tick = time;
        let action = if interrupted && step >= 3 {
            &session.actions[1]
        } else {
            &session.actions[0]
        };
        let local = if step == 0 || action.id.ends_with(".release") {
            &action.events[0]
        } else {
            &action.events[1]
        };
        ensure!(
            local.stamp_ms <= ms && ms <= session.end.post.hud.stamp_ms,
            "route occurrence"
        );
        expected["kind"] = json!(kind);
        expected["peer"] = json!(peer);
        expected["uuid"] = json!(session.pre.uuid);
        expected["entity"] = json!(session.pre.entity);
        expected["nonce"] = json!(session.assignment.nonce);
        expected["connection"] = json!(current);
        expected["tick"] = json!(time);
        if step >= 2 {
            expected["generation"] = json!(1 + index / 5);
        }
        match kind {
            "marker" | "use" | "release" => {
                let rx = number(&row, "rx")?;
                ensure!(
                    rx > 0 && row["body"] == json!(local.body),
                    "server packet bytes"
                );
                if step > 0 {
                    ensure!(
                        rx > last_rx && (step != 1 || rx - last_rx == 1),
                        "server receive order"
                    );
                }
                last_rx = rx;
                expected["rx"] = json!(rx);
                expected["body"] = json!(local.body);
            }
            "active" | "complete" => {
                let main = session.actions[0]
                    .at
                    .hud
                    .main
                    .as_ref()
                    .ok_or_else(|| eyre!("missing held item"))?;
                expected["hand"] = json!("main");
                expected["item"] = json!(main.kind);
                expected["count"] = json!(main.count);
                expected["default"] = json!(main.vanilla_patch);
            }
            _ => {}
        }
        ensure!(row == expected, "active generation or item");
    }
    Ok(())
}

pub(super) fn evaluate(p: &Proof) -> Result<Value> {
    let reg = &p.registration;
    registration(reg)?;
    p.pg.check(&reg.owner)?;
    let mut prior = reg.registered_ms;
    let mut attempts = vec![];
    let mut summaries = vec![];
    let mut identities = BTreeSet::new();
    let mut endpoint_ids = BTreeSet::new();
    for (plan, w) in reg.plans.iter().zip(&p.worlds) {
        w.server.child_of(&reg.owner, &plan.image)?;
        ensure!(
            w.attempts.len() == plan.cases.len()
                && prior <= w.launched_ms
                && w.launched_ms <= w.stopping_ms
                && w.stopping_ms <= w.stopped_ms
                && w.stopped_ms - w.launched_ms <= 240000,
            "world lifecycle"
        );
        prior = w.launched_ms;
        if let Some(issuer) = w.observer {
            ensure!(endpoint_ids.insert(issuer), "duplicate endpoint")
        }
        let mut listener = None;
        for (index, a) in w.attempts.iter().enumerate() {
            a.process.child_of(&reg.owner, &reg.probe)?;
            let (before, _) = a.before.validate(w.server.pid, plan.port, None)?;
            let (after, _) = a
                .connected
                .validate(w.server.pid, plan.port, Some(a.process.pid))?;
            ensure!(
                prior <= a.before.stamp_ms
                    && before == after
                    && listener.is_none_or(|n| n == before)
                    && a.authority > 0
                    && endpoint_ids.insert(a.authority)
                    && identities.insert(a.pre.hud.session.clone())
                    && a.pre
                        .hud
                        .session
                        .starts_with(&format!("azalea.{}.", a.process.pid)),
                "actor endpoint"
            );
            listener = Some(after);
            ensure!(
                a.assignment == plan.bind(&w.server, &a.process, &a.connected, index)?,
                "operation binding"
            );
            attempt(a)?;
            prior = a.departed_ms;
            attempts.push(a);
            let case = a.assignment.case;
            let outcome = match case {
                Case::Setup | Case::Full => "NOT_SENT",
                Case::Control => "NO_INSTRUMENTATION",
                Case::Interrupt => "INTERRUPTED",
                Case::First | Case::Second => "COMPLETION_BRANCH",
            };
            summaries.push(
                json!({"case":case,"scope":a.assignment.branch,"session":a.pre.hud.session,
                "route":outcome,"uses_sent":a.end.events.iter().filter(|e|e.kind=="use").count(),
                "releases":a.end.events.iter().filter(|e|e.kind=="release").count(),
                "uses_received":if plan.measured{Some(usize::from(case.marked()))}else{None},
                "consumption":if case.sends(){"UNKNOWN"}else{"NOT_SENT"},"receipt":null}),
            );
        }
        ensure!(prior <= w.stopping_ms, "server stopped before departure");
        observations(plan, w)?;
        console::transcript(plan, w)?;
        prior = w.stopped_ms;
    }
    p.store.check(&p.pg, &attempts)?;
    Ok(
        json!({"mode":"REFERENCE_ONLY","run":reg.id,"cases":summaries,"store":sha(&p.store)?,
        "confirmed":0,"teachers":0,"decisions":0,"learning":0,"prediction_inputs":0,
        "credit":emo_minecraft_probe::hud::credits()}),
    )
}

pub(super) fn originals(root: &Path, p: &Proof) -> Result<()> {
    let reg = &p.registration;
    ensure!(
        read_raw(&root.join("registration.json"))? == serde_json::to_vec(reg)?
            && digest(&std::env::current_exe()?)? == reg.owner.exe
            && digest(&probe_path()?)? == reg.probe,
        "original run identity"
    );
    for (plan, w) in reg.plans.iter().zip(&p.worlds) {
        let dir = plan.dir(root);
        machine::private(&dir)?;
        ensure!(
            server::files(&dir)? == w.files
                && read_raw(&dir.join("server.json"))?
                    == serde_json::to_vec(&(&w.server, w.observer, w.launched_ms))?,
            "changed world file"
        );
        server::effective(&dir, plan.port)?;
        console::replay(plan, w, &text(&dir.join("server.log"))?)?;
        ensure!(
            rows::<Value>(&dir.join("commands.jsonl"))?
                == json!(w.commands).as_array().unwrap().as_slice(),
            "console transcript"
        );
        if plan.measured {
            ensure!(
                json!(rows::<server::Datagram>(&dir.join("observer.jsonl"))?) == json!(w.messages),
                "observer originals"
            );
        } else {
            ensure!(
                !dir.join("observer.jsonl").try_exists()?,
                "unexpected observer file"
            );
        }
        for (i, a) in w.attempts.iter().enumerate() {
            let path = dir.join(i.to_string());
            ensure!(
                read_raw(&path.join("attempt.json"))? == serde_json::to_vec(a)?
                    && read_raw(&path.join("commit.json"))? == serde_json::to_vec(&a.commit)?
                    && read_raw(&path.join("launch.json"))?
                        == serde_json::to_vec(&(&a.process, a.authority, &a.before))?
                    && read_raw(&path.join("connection.json"))?
                        == serde_json::to_vec(&(&a.connected, &a.assignment))?,
                "changed session original"
            );
            let mut expected = vec![serde_json::to_string(&a.pre)?];
            for action in &a.actions {
                expected.push(serde_json::to_string(action)?);
            }
            expected.push(serde_json::to_string(&json!(a.end))?);
            ensure!(
                text(&path.join("actor.jsonl"))? == format!("{}\n", expected.join("\n"))
                    && text(&path.join("actor.log"))?.contains("gateway spawned"),
                "changed actuator original"
            );
        }
    }
    Ok(())
}
