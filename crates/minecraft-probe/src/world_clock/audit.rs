//! Reconstruct from immutable primary evidence. No server methods are
//! reachable from this path. Each completed prefix is also a launch gate.
use super::*;
use projection::Interval;
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub boot: runtime::Boot,
    pub save: save::Restore,
    pub reopened: Option<String>,
    pub pages: Vec<own::Page>,
    pub native: Vec<native::Datagram>,
}
pub fn load(root: &Path, plan: &Plan, current: bool) -> Result<Capture> {
    let dir = root.join(&plan.case);
    let boot: runtime::Boot = read(&dir.join("boot.json"))?;
    ensure!(&boot.plan == plan, "wrong boot for archive");
    ensure!(
        boot.server.file == save::key(&runtime::image_path(plan, root)?.metadata()?)
            && boot.actor.file == save::key(&probe_path()?.metadata()?),
        "launch image generation"
    );
    let pages = boot.originals(&dir)?;
    let native = if plan.measured() {
        rows(&dir.join("observer.jsonl"))?
    } else {
        Vec::new()
    };
    let save: save::Tree = read(&dir.join("save.json"))?;
    if current {
        ensure!(
            save == save::tree(&plan.cwd(root))?,
            "stopped server changed"
        );
    }
    let restore = save::check(&dir.join("copy"), &save, boot.stop, boot.exit)?;
    let reopen = dir.join("reopen.json");
    ensure!(reopen.try_exists()? == plan.restore(), "wrong reopen count");
    let reopened = if plan.restore() {
        Some(sha(&read::<save::Tree>(&reopen)?)?)
    } else {
        None
    };
    Ok(Capture {
        boot,
        save: restore,
        reopened,
        pages,
        native,
    })
}

pub struct Outcome {
    pub records: Vec<Value>,
    pub report: Value,
}

pub fn reconstruct(r: &Registration, build: &Value, cases: &[Capture]) -> Result<Outcome> {
    ensure!(
        !cases.is_empty() && cases.len() <= 3,
        "unregistered boot count"
    );
    let mut pids = BTreeSet::from([r.owner.pid]);
    let mut fds = BTreeSet::new();
    let mut prev = r.at;
    let mut worlds = vec![];
    let mut records = vec![];
    let mut boundary = Value::Null;
    let mut previous = None;
    for (i, case) in cases.iter().enumerate() {
        let plan = &r.plans[i];
        let b = &case.boot;
        let peer = b.check(r, build, plan)?;
        range(prev, b.launch, 3_600_000)?;
        prev = b.exit;
        ensure!(
            pids.insert(b.server.process.pid)
                && pids.insert(b.actor.process.pid)
                && b.connected.rows.iter().all(|row| fds.insert(row.inode))
                && [b.server.socket, b.actor.socket]
                    .into_iter()
                    .flatten()
                    .all(|fd| fds.insert(fd)),
            "process or socket generation reused"
        );
        let prior = if plan.restore() {
            let prior = &cases[0].save;
            ensure!(
                case.reopened.as_ref() == Some(&prior.seal)
                    && prior.world[..2] == case.save.world[..2]
                    && prior.server[..2] == case.save.server[..2]
                    && case.save.last_played > prior.last_played,
                "save or directory generation"
            );
            Some(prior)
        } else {
            ensure!(
                case.reopened.is_none()
                    && (i == 0 || case.save.world[..2] != cases[0].save.world[..2]),
                "fresh world missing"
            );
            None
        };
        let ledger = if plan.measured() {
            let l = native::decode(&case.native, &b.server.process, b.launch.ms, prior, true)?;
            ensure!(
                peer == format!("127.0.0.1:{}", l.peer[1])
                    && l.opened <= b.player_start.ms
                    && b.permit.ms <= l.accepts[0].0
                    && b.permit.ms <= l.join
                    && l.join <= b.connected.stamp_ms
                    && b.checked.stamp_ms <= l.leave
                    && l.leave <= b.stop.ms
                    && b.stop.ms <= l.stopped
                    && l.closed <= b.exit.ms
                    && case.native.last().is_some_and(|d| d.at <= b.exit.ms + 1000),
                "native connection or stop boundary"
            );
            Some(l)
        } else {
            ensure!(case.native.is_empty(), "control is uninstrumented");
            None
        };
        let points = reception::cuts(
            &case.pages,
            &b.ingested,
            b.actor.process.pid,
            b.permit,
            b.actor_exit,
            ledger.as_ref(),
        )?;
        let mut clock = Value::Null;
        let mut missing = vec![];
        let mut refs = vec![];
        if let Some(l) = ledger {
            let base = match previous {
                Some((a, _)) => Interval::at(a, a.z)?,
                None => 0,
            };
            let here = Interval::closed(&l, base)?;
            let first = projection::inventory(plan, &points[0], here)?;
            let second = projection::inventory(plan, &points[1], here)?;
            if let Some((a, end)) = previous {
                boundary = projection::boundary(a, end, here, points[0].cut.game_time)?;
                records.push(projection::gap(plan, &records[1], &first));
            }
            refs.push(first["record_id"].clone());
            refs.push(second["record_id"].clone());
            records.extend([first, second]);
            previous = Some((here, points[1].cut.game_time));
            clock = json!({"interval":here,"ticks":l.ticks,"closed_ms":l.closed,"sends":l.sends});
        } else {
            missing.extend([
                "native_generation",
                "actual_step",
                "ticker_closure",
                "continuity",
            ]);
        }
        worlds.push(json!({
            "plan":plan,"connection":b.connection,"samples":points,"archive":case.save.seal,
            "time_receipts":case.pages.iter().flat_map(|p|&p.records).filter(|r|matches!(r.packet,own::Packet::Time{..})).collect::<Vec<_>>(),
            "records":refs,"native":clock,"missing":missing,"native_datagrams":case.native.len()
        }));
    }
    Ok(Outcome {
        records,
        report: json!({"contract":"private-world-clock.v1","mode":"REFERENCE_ONLY","worlds":worlds,"boundary":boundary,"actions":0,"core_step":0,"sim_time_ms":0}),
    })
}
pub fn compare(expected: &Outcome, records: &[Value]) -> Result<()> {
    ensure!(
        records.len() == 5 && expected.records.len() == 5,
        "incomplete projection"
    );
    for (i, (e, rec)) in expected.records.iter().zip(records).enumerate() {
        ensure!(rec == e, "record mismatch {i}");
    }
    let a = &records[1];
    let gap = &records[2];
    let b = &records[3];
    ensure!(
        a["clock"]["world_id"] == b["clock"]["world_id"]
            && a["clock"]["world_epoch"] == b["clock"]["world_epoch"]
            && a["clock"]["world_boot_id"] != b["clock"]["world_boot_id"]
            && a["identity"]["agent_id"] == b["identity"]["agent_id"]
            && a["identity"]["branch_id"] == b["identity"]["branch_id"]
            && a["identity"]["run_id"] != b["identity"]["run_id"]
            && a["source"]["source_boot_id"] != b["source"]["source_boot_id"]
            && gap["identity"] == b["identity"]
            && gap["clock"] == b["clock"]
            && gap["last_observed_clock"] == a["clock"]
            && gap["last_confirmed_source"] == a["source"]
            && gap["first_available_source"] == b["source"],
        "restart links"
    );
    Ok(())
}
