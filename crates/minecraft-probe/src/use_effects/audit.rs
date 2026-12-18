//! Independent replay of a closed experiment. No launcher, console write,
//! database mutation, delivery, or measurement publication API.
use super::*;

mod arrivals;
mod observer;
mod series;
mod values;
mod verdict;
mod writes;

fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn registration(p: &Proof) -> Result<()> {
    overlay::metadata(&p.registration.build)?;
    let reg = &p.registration;
    let image = reg.build["instrumented_sha256"]
        .as_str()
        .ok_or_else(|| eyre!("build image"))?;
    let scenarios = reg.suite.scenarios();
    ensure!(
        reg.description == description()
            && hex(&reg.id, 32)
            && reg.owner.pid > 1
            && !reg.owner.host.is_empty()
            && hex(&reg.owner.exe, 64)
            && hex(&reg.domain, 64)
            && hex(&reg.probe, 64)
            && reg.plans.len() == scenarios.len()
            && p.worlds.len() == scenarios.len()
            && hex(image, 64)
            && image != CONTROL
            && reg.build["control_sha256"] == CONTROL,
        "registration"
    );
    let mut ports = BTreeSet::new();
    let mut tokens = BTreeSet::from([&reg.id]);
    for (plan, scenario) in reg.plans.iter().zip(scenarios) {
        ensure!(
            plan.scenario == scenario
                && plan.measured == (scenario != Scenario::Control)
                && plan.image == if plan.measured { image } else { CONTROL }
                && plan.port > 0
                && ports.insert(plan.port)
                && hex(&plan.world, 32)
                && hex(&plan.boot, 32)
                && tokens.insert(&plan.world)
                && tokens.insert(&plan.boot)
                && plan.cases.iter().map(|(c, _)| *c).eq(plan.cases()),
            "registered cases"
        );
        for (_, nonce) in &plan.cases {
            ensure!(hex(nonce, 32) && tokens.insert(nonce), "nonce conflict");
        }
    }
    p.pg.check(&reg.owner)?;
    // A cold start needs a strictly greater i64 timestamp. No comparison
    // between wall time and CLOCK_MONOTONIC. The five files in configs()
    // begin with PG_VERSION; the cold read checks all five originals.
    ensure!(
        p.pg.bin.is_absolute()
            && (1..i64::MAX).contains(&p.pg.started_us)
            && p.pg.configs.len() == 5
            && p.pg.configs[0] == hash(b"17\n")
            && p.pg.configs.iter().all(|digest| hex(digest, 64)),
        "PostgreSQL registration"
    );
    Ok(())
}

fn attempt(a: &Attempt) -> Result<Option<arrivals::Changes>> {
    let instructions = a.assignment.instructions(&a.pre)?;
    let c = &a.commit;
    let post = &a.end.post;
    ensure!(
        a.before.stamp_ms <= a.pre.hud.stamp_ms
            && a.pre.hud.stamp_ms <= a.connected.stamp_ms
            && a.connected.stamp_ms <= c.durable_ms
            && c.durable_ms <= post.hud.stamp_ms
            && post.hud.stamp_ms <= a.departed_ms
            && a.departed_ms - a.before.stamp_ms <= 45_000
            && instructions.len() == a.actions.len()
            && c.admissions.len() == a.actions.len(),
        "session chronology"
    );
    let mut previous = c.durable_ms;
    let mut events = vec![];
    for ((op, action), bound) in instructions.iter().zip(&a.actions).zip(&c.admissions) {
        ensure!(
            bound.id == op.id
                && previous <= bound.request_ms
                && bound.request_ms <= bound.permit_ms
                && bound.permit_ms <= action.admitted_ms
                && action.finished_ms <= bound.closed_ms
                && bound.closed_ms <= post.hud.stamp_ms,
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
        series::permit(c.durable_ms, bound.request_ms, action.until_ms, release)?;
        action.check(op)?;
        // Each actuator starts a fresh Azalea predictor at zero. Its
        // only start_predicting call is the single ordinary UseItem.
        ensure!(op.release || action.seq == 1, "prediction sequence");
        previous = bound.closed_ms;
        events.extend_from_slice(&action.events);
    }
    ensure!(
        a.end.events == events
            && a.actions
                .last()
                .is_none_or(|last| post.hud.watermark >= last.e
                    && post
                        .hud
                        .stamp_ms
                        .checked_sub(last.finished_ms)
                        .is_some_and(|ms| ms >= 3600))
            && (a.assignment.case != Case::Wait || post.hud.stamp_ms - c.durable_ms >= 11000),
        "post use continuity"
    );
    let changes = arrivals::replay(a)?;
    // Login is recorded before Spawn. The gateway waits 2000 + 250 ms,
    // then the effects player waits another 400 ms before sampling.
    ensure!(
        a.pre
            .hud
            .stamp_ms
            .checked_sub(a.end.trace[0].ms)
            .is_some_and(|ms| ms >= 2650),
        "login startup delay"
    );
    Ok(changes)
}

#[derive(Default)]
struct Identities {
    endpoints: BTreeSet<u64>,
    sessions: BTreeSet<String>,
    children: BTreeSet<(u32, String)>,
}

impl Identities {
    fn child(&mut self, process: &Process, owner: &Process, exe: &str) -> Result<()> {
        process.child_of(owner, exe)?;
        ensure!(
            self.children.insert((process.pid, process.start.clone())),
            "reused process"
        );
        Ok(())
    }

    fn actors(
        &mut self,
        reg: &Registration,
        plan: &Plan,
        w: &World,
    ) -> Result<(Vec<String>, Vec<Option<arrivals::Changes>>)> {
        let mut prior = w.launched_ms;
        let mut listener = None;
        let mut peers = Vec::new();
        let mut samples = Vec::new();
        for (i, a) in w.attempts.iter().enumerate() {
            let previous = i
                .checked_sub(1)
                .map(|j| &w.attempts[j])
                .filter(|prev| prev.assignment.case == Case::Wait);
            let other = previous.map(|prev| prev.process.pid);
            self.child(&a.process, &reg.owner, &reg.probe)?;
            let (before, _) = server::validate(&a.before, w.server.pid, plan.port, other, None)?;
            let (after, peer) = server::validate(
                &a.connected,
                w.server.pid,
                plan.port,
                other,
                Some(a.process.pid),
            )?;
            // Only compare sockets known to coexist. The inherited Unix
            // endpoints cannot be either end of a Java TCP connection.
            let private = [
                Some(a.authority),
                previous.map(|wait| wait.authority),
                w.observer,
            ];
            ensure!(
                a.before
                    .rows
                    .iter()
                    .chain(&a.connected.rows)
                    .all(|row| !private.contains(&Some(row.inode))),
                "Java and private endpoint alias"
            );
            if let Some(target) = previous {
                ensure!(
                    target.commit.durable_ms <= a.before.stamp_ms
                        && a.departed_ms <= target.departed_ms
                        && a.end.post.hud.stamp_ms <= target.end.post.hud.stamp_ms
                        && target.process.pid != a.process.pid
                        && target.pre.entity != a.pre.entity
                        && target.pre.uuid != a.pre.uuid
                        && peers.last() != Some(&peer),
                    "two actor overlap"
                );
            } else {
                ensure!(prior <= a.before.stamp_ms, "session overlap");
                if i > 0 {
                    ensure!(
                        a.before
                            .stamp_ms
                            .checked_sub(prior)
                            .is_some_and(|ms| ms >= 400),
                        "reentry delay"
                    );
                }
            }
            ensure!(
                before == after
                    && listener.is_none_or(|n| n == before)
                    && a.authority > 0
                    && self.endpoints.insert(a.authority)
                    && self.sessions.insert(a.pre.hud.session.clone())
                    && a.pre
                        .hud
                        .session
                        .starts_with(&format!("azalea.{}.", a.process.pid)),
                "actor endpoint"
            );
            ensure!(
                a.pre.profile == plan.actor(i)
                    && a.pre.hud.actor == plan.actor(i)
                    && a.assignment == plan.bind(&w.server, &a.process, &a.connected, i)?,
                "operation binding"
            );
            samples.push(attempt(a).wrap_err_with(|| format!("actor {i}"))?);
            peers.push(peer);
            listener = Some(after);
            prior = prior.max(a.departed_ms);
        }
        ensure!(prior <= w.stopping_ms, "server stopped before departure");
        // The paired actors share one pause after both departures.
        ensure!(
            w.stopping_ms.checked_sub(prior).is_some_and(|ms| ms >= 400),
            "stop delay"
        );
        Ok((peers, samples))
    }
}

pub(super) fn evaluate(p: &Proof) -> Result<Value> {
    registration(p)?;
    let reg = &p.registration;
    let mut identities = Identities::default();
    let mut verdict = verdict::Review::default();
    let mut attempts = vec![];
    let mut prior = reg.registered_ms;
    for (plan, w) in reg.plans.iter().zip(&p.worlds) {
        identities.child(&w.server, &reg.owner, &plan.image)?;
        // The same postmaster remains alive across every trial world.
        ensure!(
            p.pg.process.pid != w.server.pid
                && w.attempts.iter().all(|a| p.pg.process.pid != a.process.pid),
            "overlapping PostgreSQL process"
        );
        ensure!(
            w.attempts.len() == plan.cases.len()
                && prior <= w.launched_ms
                && w.launched_ms <= w.stopping_ms
                && w.stopping_ms <= w.stopped_ms
                && w.stopped_ms - w.launched_ms <= 240_000,
            "world lifecycle"
        );
        prior = w.stopped_ms;
        if let Some(issuer) = w.observer {
            ensure!(identities.endpoints.insert(issuer), "duplicate endpoint");
        }
        let (peers, samples) = identities.actors(reg, plan, w)?;
        let sessions = if plan.measured {
            observer::verify(w, &peers)?
        } else {
            ensure!(
                w.observer.is_none() && w.messages.is_empty() && w.effects.is_empty(),
                "unexpected control observer"
            );
            vec![]
        };
        console::transcript(plan, w)?;
        verdict
            .world(plan, w, &samples, &sessions)
            .wrap_err_with(|| format!("{:?}", plan.scenario))?;
        attempts.extend(w.attempts.iter());
    }
    p.store.check(&p.pg, &attempts)?;
    Ok(
        json!({"mode":"REFERENCE_ONLY","suite":reg.suite,"run":reg.id,
        "cases":verdict.cases,"store":sha(&p.store)?,
        "confirmed":0,"teachers":0,"decisions":0,"learning":0,"prediction_inputs":0,
        "measurement_inputs":0, "credit":emo_minecraft_probe::hud::credits()}),
    )
}

fn lines<T: Serialize>(path: &Path, entries: &[T]) -> Result<()> {
    let mut expected = Vec::new();
    for value in entries {
        serde_json::to_writer(&mut expected, value)?;
        expected.push(b'\n');
    }
    ensure!(read_raw(path)? == expected, "changed datagram originals");
    Ok(())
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
            json!(rows::<Value>(&dir.join("commands.jsonl"))?) == json!(w.commands),
            "console transcript"
        );
        let audit = dir.join("observer.jsonl");
        let effects = dir.join("effects.jsonl");
        if plan.measured {
            lines(&audit, &w.messages)?;
            lines(&effects, &w.effects)?;
        } else {
            ensure!(
                !audit.try_exists()? && !effects.try_exists()?,
                "unexpected observer file"
            );
        }
        for a in &w.attempts {
            let path = dir.join(&a.assignment.nonce);
            machine::private(&path)?;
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
