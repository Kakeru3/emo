//! Build the expected document *before* running the capture example. Obtain
//! bytes directly from PostgreSQL, and projections from independent CLI reads.
use super::*;
use pg::Calls;
use postgres::Client;

pub const MODES: [&str; 3] = ["one-pass", "two-pass", "block-recall"];
const FORMAT: &str = "emo.workspace-reference.v1";

fn raw(kind: &str, id: &str, bytes: &[u8]) -> Result<V> {
    ensure!(bytes.len() <= 1024 * 1024, "個別原文サイズ");
    parse(bytes)?;
    Ok(
        json!({"kind":kind,"id":id,"bytes":bytes.len(),"sha256":sha(bytes),"text":std::str::from_utf8(bytes)?}),
    )
}
pub fn value(raw: &V) -> Result<V> {
    Ok(parse(strv(&raw["text"])?.as_bytes())?)
}
pub fn h(value: &V) -> String {
    let mut canonical = value.clone();
    canonical.sort_all_objects();
    sha(canonical.to_string().as_bytes())
}

fn frame(db: &mut Client, agent: &str, branch: &str, revision: i64, kind: &str) -> Result<V> {
    let row = db.query_one(
        "SELECT writer_epoch,commit_id,state_bytes,encode(state_digest,'hex')
        FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
        &[&agent, &branch, &revision],
    )?;
    let id: &str = row.get(1);
    let state = raw(kind, id, row.get(2))?;
    ensure!(
        state["sha256"] == row.get::<_, &str>(3),
        "PG 保存バイトの digest"
    );
    Ok(json!({"revision":revision,"writer_epoch":row.get::<_,i64>(0),"commit_id":id,"state":state}))
}
fn history(
    db: &mut Client,
    cli: &mut Calls,
    agent: &str,
    branch: &str,
    role: &str,
    end: i64,
) -> Result<V> {
    let mut frames = Vec::new();
    let mut previous = V::Null;
    for rev in 1..=end {
        let mut f = frame(db, agent, branch, rev, "source")?;
        let r = rev.to_string();
        let cli_view = cli.reference(&["inspect", agent, branch, &r])?;
        let recompute = cli.reference(&["recompute", agent, branch, &r])?;
        let mut snapshot = value(&f["state"])?;
        let hex = snapshot
            .as_object_mut()
            .context("snapshot")?
            .remove("core_postcard_hex")
            .context("postcard")?;
        let core = strv(&hex)?
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| Ok(u8::from_str_radix(std::str::from_utf8(b)?, 16)?))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            strv(&hex)?.len() == core.len() * 2 && sha(&core) == snapshot["core_sha256"],
            "Core ダイジェスト"
        );
        ensure!(
            snapshot == cli_view["snapshot"]
                && snapshot["agent"] == agent
                && snapshot["branch"] == branch
                && snapshot["revision"] == rev
                && snapshot["format"] == "emo.reference-run.v2"
                && snapshot["mode"] == "REFERENCE_ONLY"
                && snapshot["previous_frame_sha256"] == previous,
            "原状態と CLI 投影 {role} {rev}"
        );
        ensure!(
            cli_view["commit_id"] == f["commit_id"]
                && cli_view["frame_sha256"] == f["state"]["sha256"]
                && recompute
                    == json!({"matches":true,"revision":rev,"recomputed_sha256":f["state"]["sha256"]}),
            "原状態の再計算 {role} {rev}"
        );
        previous = f["state"]["sha256"].clone();
        let args: &[&(dyn postgres::types::ToSql + Sync)] = &[&agent, &branch, &rev];
        let inputs=db.query("SELECT a.position,j.record_id,j.world_id,j.world_epoch,j.world_boot_id,j.source_id,j.source_boot_id,j.source_seq,j.ingest_seq,j.payload,encode(j.digest,'hex')
            FROM emo_store.applied_inputs a JOIN emo_store.input_journal j USING(agent_id,branch_id,record_id)
            WHERE a.agent_id=$1 AND a.branch_id=$2 AND a.revision=$3 ORDER BY a.position",args)?;
        let mut accepted = vec![];
        let mut expected = vec![];
        for row in inputs {
            let id: &str = row.get(1);
            let payload = raw("input", id, row.get(9))?;
            ensure!(payload["sha256"] == row.get::<_, &str>(10), "入力 digest");
            expected.push(json!({"id":id,"sha256":payload["sha256"],"value":value(&payload)?}));
            accepted.push(json!({"position":row.get::<_,i32>(0),"world_id":row.get::<_,&str>(2),
                "world_epoch":row.get::<_,i64>(3),"world_boot_id":row.get::<_,&str>(4),
                "source_id":row.get::<_,&str>(5),"source_boot_id":row.get::<_,&str>(6),
                "source_seq":row.get::<_,i64>(7),"ingest_seq":row.get::<_,i64>(8),"payload":payload}));
        }
        ensure!(
            accepted.len() == usize::from(rev != 1) && cli_view["inputs"] == json!(expected),
            "適用入力の件数と投影"
        );
        let mut outbox = vec![];
        for row in db.query(
            "SELECT message_id,payload,encode(digest,'hex') FROM emo_store.outbound_messages
            WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
            args,
        )? {
            let id: &str = row.get(0);
            let send = raw("outbound", id, row.get(1))?;
            ensure!(
                send["sha256"] == row.get::<_, &str>(2)
                    && value(&send)? == snapshot["open"]
                    && snapshot["open"]["message_id"] == id,
                "原意図と送出"
            );
            let state = if id == "action.z" {
                "UNKNOWN"
            } else {
                "CONFIRMED"
            };
            ensure!(
                cli_view["dispatch_at_read_time"]["status"] == state,
                "配送の読取時点"
            );
            outbox.push(send);
        }
        ensure!(
            outbox.len() == usize::from(snapshot["phase"] == "selected"),
            "送出数"
        );
        let mut settlement = V::Null;
        if snapshot["phase"] == "settled" {
            let payload = &accepted[0]["payload"];
            let receipt = value(payload)?;
            let id = strv(&receipt["intent"]["message_id"])?;
            let row=db.query_one("SELECT c.claimed_epoch,r.confirmed_epoch,w.sequence,r.evidence,w.evidence,encode(w.digest,'hex'),o.payload,o.revision
                FROM emo_store.dispatch_claims c JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
                JOIN emo_store.outbound_messages o USING(agent_id,branch_id,message_id)
                JOIN emo_reference_world.receipts w ON (w.agent,w.branch,w.action_id)=(c.agent_id,c.branch_id,c.message_id)
                WHERE c.agent_id=$1 AND c.branch_id=$2 AND c.message_id=$3",&[&agent,&branch,&id])?;
            let dispatched = raw("dispatch", id, row.get(3))?;
            let world = raw("world", id, row.get(4))?;
            ensure!(
                world["text"] == dispatched["text"]
                    && world["text"] == payload["text"]
                    && world["sha256"] == row.get::<_, &str>(5)
                    && receipt["intent_sha256"] == sha(row.get(6))
                    && row.get::<_, i64>(7) == rev - 1,
                "適用結果、受理と世界の証拠"
            );
            settlement = json!({"claimed_epoch":row.get::<_,i64>(0),"confirmed_epoch":row.get::<_,i64>(1),"sequence":row.get::<_,i64>(2),"dispatch":dispatched,"world":world});
        }
        f["recompute"] = recompute;
        f["inputs"] = json!(accepted);
        f["outbox"] = json!(outbox);
        f["settlement"] = settlement;
        frames.push(f);
    }
    Ok(json!({"agent":agent,"branch":branch,"role":role,"frames":frames}))
}

fn derived(db: &mut Client, cli: &mut Calls, target: &V, cal: &V) -> Result<Vec<V>> {
    let agent = strv(&target["agent"])?;
    let branch = strv(&target["branch"])?;
    let mut profiles = vec![];
    for (mode, profile) in MODES.into_iter().zip(PROFILES) {
        let destination = format!("ws.{}", h(&json!([FORMAT, agent, branch, profile, cal])));
        let mut parent = V::Null;
        let mut frames = Vec::new();
        for origin in arr(&target["frames"])? {
            let rev = origin["revision"].as_i64().context("原版")?;
            let r = rev.to_string();
            let mut f = frame(db, agent, &destination, rev, "workspace")?;
            let frame = value(&f["state"])?;
            let mut read = |op: &str| cli.workspace(&[op, agent, branch, mode, &r], !cal.is_null());
            let inspect = parse(&read("inspect")?)?;
            let verified = parse(&read("verify")?)?;
            let report = read("report-view")?;
            let view = parse(&report)?;
            let digest = h(&frame);
            ensure!(
                inspect
                    == json!({"frame":frame,"derived_branch":destination,"frame_digest":digest}),
                "派生検査 {profile} {rev}"
            );
            ensure!(
                verified
                    == json!({"matches":true,"verified_revisions":rev,"derived_branch":destination,"final_digest":digest}),
                "派生の再計算 {profile} {rev}"
            );
            ensure!(
                frame["parent"] == parent
                    && frame["profile"] == profile
                    && frame["calibration"] == *cal
                    && frame["format"] == FORMAT
                    && f["commit_id"] == format!("workspace.{rev}"),
                "派生の系譜 {profile} {rev}"
            );
            let expected_writer = if !cal.is_null() && rev > 2 { 2 } else { 1 };
            ensure!(
                f["writer_epoch"] == expected_writer
                    && view["source_state"]["writer_epoch"] == expected_writer
                    && view["source_state"]["state_revision"] == rev
                    && view["source_state"]["branch_id"] == destination,
                "派生の writer と読出し"
            );
            parent = json!(digest);
            f["verify"] = verified;
            f["report"] = raw("report", strv(&view["verbal_report_view_id"])?, &report)?;
            frames.push(f);
        }
        profiles.push(json!({"profile":profile,"derived_branch":destination,"frames":frames}));
    }
    Ok(profiles)
}

pub fn collect(db: &mut Client, cli: &mut Calls, b: &str, cal: V) -> Result<[V; 3]> {
    let subject = history(db, cli, "subject", "life", "target", 5)?;
    let other = history(db, cli, b, "other-life", "target", 6)?;
    let fit = history(db, cli, "fit", "life", "fit", 4)?;
    let heldout = history(db, cli, "hold", "life", "heldout", 4)?;
    for row in [&fit, &heldout] {
        let f = &row["frames"];
        let sample = json!({"first_revision":2,"agent":row["agent"],"branch":"life","action":"avoid-loss","start_energy":900,"delta":-1,"elapsed_ms":30000,"selection":f[1]["state"]["sha256"],"receipt":f[2]["state"]["sha256"],"observation":f[3]["state"]["sha256"]});
        ensure!(cal[strv(&row["role"])?] == sample, "校正原本");
    }
    let profiles = derived(db, cli, &subject, &cal)?;
    let other_profiles = derived(db, cli, &other, &V::Null)?;
    let doc = |n: usize, histories: Vec<V>, profiles: Vec<V>, cal: V| {
        json!({"format":"emo.workspace-observer.v1",
        "mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","subjective_experience":"not_determined",
        "through":n,"calibration":cal,"histories":histories,"profiles":profiles})
    };
    let a = doc(5, vec![subject, fit, heldout], profiles, cal);
    let b = doc(6, vec![other], other_profiles, V::Null);
    let mut c = a.clone();
    c["through"] = json!(2);
    c["histories"][0]["frames"]
        .as_array_mut()
        .context("C 原版")?
        .truncate(2);
    for profile in c["profiles"].as_array_mut().context("C 条件")? {
        profile["frames"]
            .as_array_mut()
            .context("C 派生版")?
            .truncate(2);
    }
    Ok([a, b, c])
}

pub fn raws(doc: &V) -> Result<BTreeMap<String, &[u8]>> {
    let mut files = BTreeMap::new();
    for hist in arr(&doc["histories"])? {
        for row in arr(&hist["frames"])? {
            let id = format!("{}-{}", strv(&hist["role"])?, row["revision"]);
            for (part, raw) in [
                ("state", &row["state"]),
                ("input", &row["inputs"][0]["payload"]),
                ("intent", &row["outbox"][0]),
                ("receipt", &row["settlement"]["dispatch"]),
                ("world", &row["settlement"]["world"]),
            ] {
                if !raw.is_null() {
                    ensure!(
                        files
                            .insert(format!("{id}-{part}.json"), strv(&raw["text"])?.as_bytes())
                            .is_none(),
                        "原本名の重複"
                    );
                }
            }
        }
    }
    for profile in arr(&doc["profiles"])? {
        for row in arr(&profile["frames"])? {
            let id = format!("{}-{}", strv(&profile["profile"])?, row["revision"]);
            for (part, raw) in [("frame", &row["state"]), ("report", &row["report"])] {
                ensure!(
                    files
                        .insert(format!("{id}-{part}.json"), strv(&raw["text"])?.as_bytes())
                        .is_none(),
                    "原本名の重複"
                );
            }
        }
    }
    Ok(files)
}

#[derive(Default, serde::Serialize, PartialEq, Debug)]
pub struct Counts {
    passes: usize,
    slots: usize,
    uses: usize,
    available: usize,
    consumed: usize,
    local_refs: usize,
}
impl Counts {
    pub fn add(&mut self, pass: &V) -> Result<()> {
        let slots = arr(&pass["slots"])?;
        let uses = arr(&pass["uses"])?;
        self.passes += 1;
        self.slots += slots.len();
        self.uses += uses.len();
        for slot in slots {
            self.available += arr(&slot["available_to"])?.len();
        }
        for use_ in uses {
            self.consumed += arr(&use_["input_slots"])?.len();
            self.local_refs += arr(&use_["local_refs"])?.len();
        }
        Ok(())
    }
    pub fn full(&self) -> Result<()> {
        ensure!(
            *self
                == Self {
                    passes: 25,
                    slots: 46,
                    uses: 90,
                    available: 117,
                    consumed: 112,
                    local_refs: 30
                },
            "A 全条件の件数 {self:?}"
        );
        Ok(())
    }
}
pub fn output<'a>(frame: &'a V, pass: &V, consumer: &str) -> Result<&'a V> {
    let item = arr(&pass["uses"])?
        .iter()
        .find(|u| u["consumer"] == consumer)
        .context("処理")?;
    frame["blobs"]
        .get(strv(&item["output_ref"])?)
        .context("処理出力の参照")
}
fn known_pass(frame: &V, pass: &V, rev: usize) -> Result<()> {
    let source = &frame["source"];
    let slots = arr(&pass["slots"])?;
    let uses = arr(&pass["uses"])?;
    let recall =
        rev >= 4 && rev.is_multiple_of(2) && pass["index"] == 2 && frame["profile"] == "TwoPass";
    ensure!(
        source["sim_ms"] == pass["sim_ms"]
            && slots.len() == if rev == 1 { 1 } else { 2 + usize::from(recall) },
        "pass 時刻と枠"
    );
    for (id, slot) in slots.iter().enumerate() {
        ensure!(
            slot["id"] == id
                && slot["source_revision"] == rev
                && slot["source_time_ms"] == source["sim_ms"]
                && frame["blobs"].get(strv(&slot["content_ref"])?).is_some(),
            "slot 出典"
        );
        let allowed = arr(&slot["available_to"])?;
        for name in allowed {
            let actual = uses
                .iter()
                .filter(|u| {
                    u["consumer"] == *name
                        && u["input_slots"]
                            .as_array()
                            .is_some_and(|ids| ids.contains(&json!(id)))
                })
                .count();
            ensure!(
                actual == usize::from(!(rev == 1 && *name == "self_model")),
                "共有可能先と実使用"
            );
        }
    }
    for usage in uses {
        let consumer = &usage["consumer"];
        let expected: Vec<_> = slots
            .iter()
            .filter(|s| {
                s["available_to"]
                    .as_array()
                    .is_some_and(|p| p.contains(consumer))
            })
            .collect();
        let ids = expected.iter().map(|s| &s["id"]).collect::<Vec<_>>();
        ensure!(usage["input_slots"] == json!(ids), "実入力の順序");
        let pairs = expected
            .iter()
            .map(|s| json!([s["id"], s["content_ref"]]))
            .collect::<Vec<_>>();
        let digest = h(
            &json!({"implementation":FORMAT,"pass":pass["index"],"consumer":consumer,"slots":pairs,"local_refs":usage["local_refs"]}),
        );
        ensure!(
            usage["input_digest"] == digest && frame["blobs"].get(&digest).is_some(),
            "入力一式"
        );
        for key in arr(&usage["local_refs"])?
            .iter()
            .chain([&usage["output_ref"]])
        {
            ensure!(frame["blobs"].get(strv(key)?).is_some(), "局所参照と出力");
        }
        if *consumer == "self_model" {
            ensure!(
                !arr(&usage["input_slots"])?.contains(&json!(2)),
                "自己推定への直接想起"
            );
        }
    }
    let prediction = output(frame, pass, "prediction")?;
    let energy = source["body"]["energy"].as_i64().context("energy")?;
    ensure!(
        prediction
            == &json!({"calibrated":false,"provenance":"inferred","next_energy_if_recalled_effect_repeats":recall.then_some(energy-1)}),
        "予測の想起条件"
    );
    if rev.is_multiple_of(2) {
        let action = output(frame, pass, "action")?;
        ensure!(
            action
                == &json!({"candidate":"avoid-loss","recommendation":if recall{"reconsider"}else{"retain"},"world_dispatched":false}),
            "未送信の推薦"
        );
        let memory = output(frame, pass, "memory")?;
        ensure!(
            memory["cue"] == "avoid-loss"
                && memory["episode"]
                    == frame["episodes"]
                        .as_array()
                        .context("記憶")?
                        .last()
                        .cloned()
                        .unwrap_or(V::Null),
            "記憶と検索"
        );
        if recall {
            ensure!(
                slots[2]["kind"] == "recall"
                    && slots[2]["available_to"] == json!(["prediction", "action"])
                    && slots[2]["content_ref"] == h(output(frame, &frame["passes"][0], "memory")?),
                "2回目の再共有"
            );
        }
        ensure!(
            *output(frame, pass, "self_model")? == frame["pending"]["issued"]["forecasts"],
            "計算と発行"
        );
    } else if rev > 1 {
        let feedback = output(frame, pass, "self_model")?;
        ensure!(
            feedback["extra_evidence_credit"] == false
                && feedback["observed_energy_change"] == -1
                && feedback["receipt_frame"] == source["frame_sha256"],
            "受理時の自己推定"
        );
    }
    Ok(())
}

fn horizons(case: &str, frame: &V, rev: usize) -> Result<()> {
    let pending = &frame["pending"];
    let feedback = arr(&frame["feedback"])?;
    ensure!(
        feedback.len()
            == if rev >= 4 && rev.is_multiple_of(2) {
                3
            } else {
                0
            },
        "後の観測件数"
    );
    if rev == 1 {
        ensure!(pending.is_null(), "初期の予測");
        return Ok(());
    }
    let issued = &pending["issued"];
    let calibrated = case != "B" && rev < 4;
    ensure!(
        arr(&issued["forecasts"])?.len() == 3
            && pending["receipt"].is_null() == rev.is_multiple_of(2),
        "受領と発行"
    );
    for (i, ms) in [1000, 5000, 30000].into_iter().enumerate() {
        let known = calibrated && i == 2;
        let expected = json!({"horizon_ms":ms,"predicted_energy":known.then_some(899),"model_ref":known.then(||h(&frame["calibration"])),"status":if known{"heldout_fixture_match"}else{"unavailable"}});
        ensure!(
            issued["forecasts"][i] == expected,
            "{case} 版{rev} {ms}ms の発行条件"
        );
        if !feedback.is_empty() {
            let observed = i == 2;
            let item = &feedback[i];
            let measured = if observed {
                frame["source"]["body"]["energy"].clone()
            } else {
                V::Null
            };
            ensure!(
                item["horizon_ms"] == ms
                    && item["elapsed_ms"] == 30000
                    && item["forecast_revision"] == rev - 2
                    && item["status"]
                        == if observed {
                            "observed"
                        } else {
                            "no_observation_at_horizon"
                        }
                    && item["observation_energy"] == measured
                    && item["error"] == json!((observed && case == "A").then_some(0)),
                "{case} 版{rev} {ms}ms の観測と誤差"
            );
        }
    }
    Ok(())
}
pub fn check(case: &str, doc: &V) -> Result<V> {
    let (n, files) = match case {
        "A" => (5, 67),
        "B" => (6, 54),
        "C" => (2, 38),
        _ => bail!("case"),
    };
    let raw = raws(doc)?;
    ensure!(
        raw.len() == files && doc["through"] == n && doc["calibration"].is_null() == (case == "B"),
        "原本件数・校正"
    );
    let history = &doc["histories"][0];
    let mut counts = Counts::default();
    let mut identities = json!({});
    for (name, bytes) in raw {
        identities[name] = identify(bytes);
    }
    for (i, origin) in arr(&history["frames"])?.iter().enumerate() {
        let rev = i + 1;
        let selected = rev.is_multiple_of(2);
        let snapshot = value(&origin["state"])?;
        let credits = i / 2;
        let id = if case == "B" {
            ["x", "y", "z"]
        } else {
            ["a", "b", ""]
        };
        let phase = if i == 0 {
            "initial"
        } else if selected {
            "selected"
        } else {
            "settled"
        };
        if i > 0 {
            let request = id[rev / 2 - 1];
            let input = format!("{}.{request}", if selected { "scene" } else { "result" });
            ensure!(
                snapshot["input_ids"] == json!([input])
                    && snapshot["request"] == request
                    && origin["inputs"][0]["payload"]["id"] == input,
                "原入力の要求"
            );
        }
        if selected {
            let choice = &snapshot["trace"]["choice"];
            ensure!(
                choice["selected"] == "avoid-loss"
                    && arr(&choice["ranking"])?.len() == 2
                    && choice["ranking"]
                        .as_array()
                        .context("候補")?
                        .iter()
                        .all(|x| x["q"].as_array().is_some_and(|a| a.len() == 8)),
                "行為候補"
            );
            ensure!(
                origin["settlement"].is_null()
                    && snapshot["open"]["selected"] == "avoid-loss"
                    && snapshot["open"]["message_id"] == format!("action.{}", id[rev / 2 - 1]),
                "選択時の未確認"
            );
        }
        ensure!(
            snapshot["phase"] == phase
                && snapshot["observation"] == json!({"sequence":credits,"energy":900-credits})
                && snapshot["sim_ms"] == 30000 * (rev / 2),
            "原時計とエネルギー"
        );
        for (p, profile) in PROFILES.iter().enumerate() {
            let row = &doc["profiles"][p]["frames"][i];
            let frame = value(&row["state"])?;
            let report = value(&row["report"])?;
            let receipt = if i != 0 && !selected {
                value(&origin["inputs"][0]["payload"])?
            } else {
                V::Null
            };
            let source = json!({"agent":history["agent"],"branch":history["branch"],"revision":rev,"sim_ms":snapshot["sim_ms"],
                "phase":phase,"body":snapshot["observation"],"open":snapshot["open"],"previous_frame_sha256":snapshot["previous_frame_sha256"],
                "frame_sha256":origin["state"]["sha256"],"inputs":snapshot["input_ids"],"receipt":receipt,"credits":credits});
            ensure!(
                frame["source"] == source
                    && frame["profile"] == *profile
                    && frame["dt_ms"] == if selected { 30000 } else { 0 }
                    && frame["new_source_credits"] == usize::from(i > 0 && !selected)
                    && frame["source_input_count"] == usize::from(i > 0),
                "同じ原版の条件比較"
            );
            let size = if i == 0 {
                0
            } else if selected {
                1
            } else {
                2
            };
            ensure!(
                arr(&report["items"])?.len() == size
                    && report["source_self_model_id"].is_null() == (i == 0)
                    && report["created_sim_time_ms"] == snapshot["sim_ms"],
                "限定自己推定"
            );
            if i > 0 {
                ensure!(
                    report["items"][0]["feature_id"] == "own_energy"
                        && report["items"][0]["estimate"] == 900 - credits,
                    "自己推定の項目"
                );
            }
            let passes = arr(&frame["passes"])?;
            ensure!(passes.len() == if p == 0 { 1 } else { 2 }, "pass 数");
            for (key, blob) in frame["blobs"].as_object().context("blobs")? {
                ensure!(*key == h(blob), "blob digest");
            }
            horizons(case, &frame, rev)?;
            for pass in passes {
                known_pass(&frame, pass, rev)
                    .with_context(|| format!("{case} {profile} 版{rev}"))?;
                counts.add(pass)?;
            }
            let advice = if !selected {
                "no_intent"
            } else if rev >= 4 && p == 1 {
                "reconsider"
            } else {
                "retain"
            };
            ensure!(frame["recommendation"] == advice, "最終推薦");
        }
    }
    if case == "A" {
        counts.full()?;
    }
    Ok(json!({"matched":counts,"raw":identities}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_counts_detect_each_missing_relation() -> Result<()> {
        let expected = Counts {
            passes: 25,
            slots: 46,
            uses: 90,
            available: 117,
            consumed: 112,
            local_refs: 30,
        };
        expected.full()?;
        assert!(
            Counts {
                available: 112,
                ..expected
            }
            .full()
            .is_err()
        );
        assert!(
            Counts {
                consumed: 117,
                ..expected
            }
            .full()
            .is_err()
        );
        assert!(
            Counts {
                local_refs: 29,
                ..expected
            }
            .full()
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn byte_identity_is_distinct_from_sorted_value_hash() -> Result<()> {
        let original = br#"{"z":0,"a":1}"#;
        let wrapper = raw("workspace", "workspace.5", original)?;
        let doc = value(&wrapper)?;
        assert_eq!(wrapper["sha256"], sha(original));
        assert_ne!(wrapper["sha256"], h(&doc));
        assert_eq!(h(&doc), sha(br#"{"a":1,"z":0}"#));
        for invalid in [br#"{"x":1,"x":2}"#.as_slice(), b"1e999", b"[]null", b"\xff"] {
            assert!(raw("source", "test", invalid).is_err());
        }
        assert!(raw("input", "test", &vec![b' '; 1024 * 1024 + 1]).is_err());
        Ok(())
    }
    #[test]
    fn observation_with_no_forecast_cannot_have_zero_error() -> Result<()> {
        let forecasts=[1000,5000,30000].map(|ms|json!({"horizon_ms":ms,"predicted_energy":null,"model_ref":null,"status":"unavailable"}));
        let feedback = [1000, 5000, 30000].map(|ms| {
            json!({"forecast_revision":4,"horizon_ms":ms,"elapsed_ms":30000,
            "observation_energy":(ms==30000).then_some(898),"error":null,
            "status":if ms==30000{"observed"}else{"no_observation_at_horizon"}})
        });
        let mut frame = json!({"source":{"body":{"energy":898}},"pending":{"issued":{"forecasts":forecasts},"receipt":null},"feedback":feedback});
        horizons("B", &frame, 6)?;
        frame["feedback"][2]["error"] = json!(0);
        assert!(horizons("B", &frame, 6).is_err());
        frame["feedback"][2]["error"] = V::Null;
        frame["feedback"][0]["observation_energy"] = json!(0);
        assert!(horizons("B", &frame, 6).is_err());
        Ok(())
    }
}
