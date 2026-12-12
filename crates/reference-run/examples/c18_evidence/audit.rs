//! Read back all durable facts after a cold start. Expected learning is driven
//! by the frozen step and raw world effect, never by an observed decision.
use super::*;
use checks::Action;
use emo_online_head::{self as head, Event, Mask, Role};
use learning::{HeadCheck, ValueCheck};
use resolve::Episode;
use std::{
    collections::BTreeMap,
    io::{BufWriter, Write},
};
use value_formation::{
    ledger::{AxisDecision, RecordEntry, WeightEntry},
    meaning::ReferenceCore,
};

struct Audit {
    body: Observation,
    action: Option<Action>,
    head: HeadCheck,
    values: ValueCheck,
    episodes: Vec<Episode>,
    records: Vec<RecordEntry>,
    weights: Vec<WeightEntry>,
    prior: Option<Snapshot>,
    parent: Option<String>,
    step: Option<Step>,
    mapped: Value,
    contrast: Vec<Value>,
    cuts: Vec<Value>,
    choice: Value,
    labels: Vec<i32>,
}
impl Audit {
    fn new(p: &Profile) -> Self {
        Self {
            body: Observation {
                energy: p.initial_energy,
                sequence: 0,
            },
            action: None,
            head: HeadCheck::default(),
            values: ValueCheck::default(),
            episodes: vec![],
            records: vec![],
            weights: vec![],
            prior: None,
            parent: None,
            step: None,
            mapped: Value::Null,
            contrast: vec![],
            cuts: vec![],
            choice: Value::Null,
            labels: vec![],
        }
    }
    fn select(
        &mut self,
        p: &Profile,
        db: &mut Client,
        f: &persistence::Frame,
        s: &Snapshot,
        exposed: bool,
    ) -> Result<()> {
        let prev = self.prior.as_ref().unwrap();
        let issue = s.latest.as_ref().unwrap();
        let id = head::hash(issue)?;
        let i = &issue.intent;
        assert_eq!(
            (&i.agent, &i.branch),
            (&p.setup.fresh.agent, &p.setup.fresh.branch)
        );
        assert_eq!(i.request, format!("{}.{}", p.prefix, s.revision));
        assert_eq!(i.message_id, format!("action.{}", i.request));
        assert_eq!(i.revision, s.revision);
        assert_eq!(i.sim_ms, s.head.now_ms);
        assert_eq!(i.observation, self.body);
        assert_eq!(issue.contract, s.origin);
        assert_eq!(issue.scene_id, s.input_id);
        assert_eq!(issue.policy_parent, s.parent.clone().unwrap());
        assert_eq!(issue.read_head, prev.head.active);
        assert_eq!(issue.read_revision, prev.head.revision);
        let before = prev.core()?.ledger().state().learned_weights;
        self.choice = checks::choice(p, issue, &s.trace["choice"], before, exposed);
        let fcast = &s.head.forecasts[&id];
        assert_eq!(fcast.role, Role::Fresh);
        assert_eq!(fcast.read_model, issue.read_head);
        assert_eq!(fcast.read_revision, issue.read_revision);
        let recover = i.selected == "recover";
        assert_eq!(fcast.features, if recover { [1., 0.] } else { [0., 1.] });
        assert_eq!(issue.features, fcast.features);
        assert_eq!(issue.forecast, 0.);
        assert_eq!(fcast.forecast, issue.forecast);
        let selected = head::Selection {
            scope: p.setup.fresh.clone(),
            revision: 2 * s.revision as u64,
            sim_ms: i.sim_ms,
            frame: id.clone(),
            message: i.message_id.clone(),
            request: i.request.clone(),
            action: if recover {
                head::Action::Recover
            } else {
                head::Action::AvoidLoss
            },
            before: self.body.energy,
            sequence: self.body.sequence as u64,
        };
        assert_eq!(fcast.selection, selected);
        assert_eq!(
            s.events[0],
            Event::Issue {
                role: Role::Fresh,
                selected
            }
        );
        let receipt = world::effect(db, i, f.writer_epoch, true)?;
        self.action = Some(Action {
            receipt,
            exposed,
            frame: hex::encode(f.digest),
            id,
            result: None,
        });
        self.head.issued += 1;
        Ok(())
    }

    fn transition(&mut self, s: &Snapshot, sample: &Sample) -> Result<()> {
        use Step::*;
        let prev = self.prior.as_ref().unwrap();
        let action = self.action.as_ref().unwrap();
        let id = &action.id;
        let f = &s.head.forecasts[id];
        let r = &action.receipt;
        let i = &r.intent;
        assert_eq!(head::hash(s.latest.as_ref().unwrap())?, *id);
        let gap = |mask| Event::Gap {
            selection: id.clone(),
            mask,
        };
        let event = match sample.step {
            Select { .. } => s.events[0].clone(), // independently validated in select
            Receive(Reading::Regular | Reading::Low) => {
                let expected = head::Observed {
                    scope: s.head.setup.fresh.clone(),
                    revision: 2 * i.revision as u64 + 1,
                    sim_ms: i.sim_ms,
                    frame: head::hash(&(sample, id))?,
                    parent: id.clone(),
                    message: i.message_id.clone(),
                    request: i.request.clone(),
                    input_id: sample.id.clone(),
                    input_sha256: s.input_sha256.clone(),
                    sequence: r.after.sequence as u64,
                    after: r.after.energy,
                };
                assert_eq!(f.result.as_ref(), Some(&expected));
                assert!(f.mask.is_none());
                let delta = r.after.energy - i.observation.energy;
                self.head.fresh.push(id.clone());
                assert!(self.head.labels.insert(id.clone(), delta).is_none());
                self.labels.push(delta);
                Event::Observe {
                    role: Role::Fresh,
                    result: expected,
                }
            }
            Receive(Reading::NoCause) if prev.head.forecasts[id].mask == Some(Mask::Unknown) => {
                Event::Tick
            }
            Receive(Reading::NoCause) | Unknown => gap(Mask::Unknown),
            Receive(Reading::Missing | Reading::NoConfidence) => gap(Mask::Censored),
            _ => Event::Tick,
        };
        assert_eq!(s.events[0], event);
        for (key, old) in &prev.head.forecasts {
            let new = &s.head.forecasts[key];
            if key != id || !matches!(sample.step, Unknown | Receive(_)) {
                assert_eq!(old, new);
            } else {
                let mut original = new.clone();
                original.mask = old.mask;
                original.result = old.result.clone();
                assert_eq!(&original, old);
            }
        }
        if matches!(sample.step, Receive(_)) {
            assert_eq!(self.body, i.observation);
            self.body = r.after.clone();
        }
        if sample.step == Receive(Reading::NoCause) {
            assert_eq!(prev.head.fresh.len(), 1);
            assert_eq!(
                prev.head.forecasts[id].mask,
                (sample.time == 59_999 || prev.head.now_ms == 1300).then_some(Mask::Unknown)
            );
            assert_eq!(s.events.len(), if sample.time == 60_000 { 2 } else { 1 });
            if sample.time == 60_000 {
                assert_eq!(s.events[1], Event::Train);
            }
        }
        Ok(())
    }
    fn record(
        &mut self,
        input: &Sample,
        s: &Snapshot,
        core: &ReferenceCore,
        dir: &Path,
        primary: bool,
    ) -> Result<()> {
        use Step::*;
        let journal = core.ledger().record_journal();
        let fresh = !matches!(input.step, Select { .. } | Advance | Reconsider);
        assert_eq!(journal.len(), self.values.cursor + usize::from(fresh));
        assert_eq!(&journal[..self.values.cursor], self.records);
        let entry = journal.get(self.values.cursor);
        let action = self.action.as_mut().unwrap();
        action.evidence(input, s, entry);
        if let Some(e) = entry {
            if matches!(input.evidence, Evidence::World(_)) {
                action.physical(input, s, e, core, &mut self.episodes, &mut self.values)?;
                if primary && input.time == 63_000 {
                    probes::bindings(
                        &self.prior.as_ref().unwrap().core()?,
                        core,
                        s.latest.as_ref().unwrap(),
                        e,
                        dir,
                    )?;
                }
            }
            self.records.push(e.clone());
            self.values.cursor += 1;
        }
        Ok(())
    }

    fn annotate(&self, s: &Snapshot, entry: Option<&RecordEntry>) -> Value {
        // Reconsider reads the original request twice but appends no entry.
        let record = if self.step == Some(Step::Reconsider) {
            let id = format!(
                "result.{}",
                self.action.as_ref().unwrap().receipt.intent.request
            );
            Some(
                &self
                    .records
                    .iter()
                    .find(|e| e.record.record_id == id)
                    .unwrap()
                    .record,
            )
        } else {
            entry.map(|e| &e.record)
        };
        let mask = entry.map_or([false; 8], |e| {
            e.decisions.each_ref().map(|d| *d == AxisDecision::Applied)
        });
        let actual: Vec<_> = s
            .events
            .iter()
            .filter_map(|event| {
                if let Event::Observe {
                    role: Role::Fresh,
                    result,
                } = event
                {
                    Some(result.after - s.head.forecasts[&result.parent].selection.before)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(actual, self.labels);
        let exclusion = if mask.contains(&true) {
            None
        } else {
            Some(s.reason.as_deref().unwrap_or("no personal outcome input"))
        };
        json!({"observed":record.map_or([false;8],|r|r.measurements.each_ref().map(Option::is_some)),
            "requested":record.map_or([false;8],|r|r.eligible),
            "requested_credit":record.is_some_and(|r|r.new_evidence_credit),
            "applied":mask,"counted_outcome":entry.is_some_and(|e|e.counted_outcome),
            "actual_fresh_labels":actual,"exclusion":exclusion,"entry":entry})
    }

    fn check(&mut self, p: &Profile, s: &Snapshot, core: &ReferenceCore) -> Result<Value> {
        let t = s.head.now_ms;
        let before = self.prior.as_ref().map_or([0.125; 8], |old| {
            old.core().unwrap().ledger().state().learned_weights
        });
        let pending = self.values.waiting;
        let elapsed = t - self.values.last;
        let ledger = core.ledger();
        let trained = self.head.check(s, t)?;
        if let Some(prev) = &self.prior {
            let decide = prev.head.candidate.is_some();
            assert_eq!(s.events.len(), 1 + usize::from(trained || decide));
            assert_eq!(s.head.revision, prev.head.revision + s.events.len() as u64);
        }
        let changed = self.values.check(p, t, core, before);
        if changed {
            self.weights
                .push(ledger.weight_journal().last().unwrap().clone());
        }
        assert_eq!(self.weights, ledger.weight_journal());
        let reason = match (pending >= 20, elapsed >= 600_000) {
            (false, false) => "count and time pending",
            (false, true) => "count pending",
            (true, false) => "time pending",
            (true, true) => "consumed",
        };
        let value = ledger.state();
        let step = self.step;
        let stored = value.learned_weights.map(f64::from);
        let sum_error = (stored.iter().sum::<f64>() - 1.).abs();
        let l1: f64 = stored
            .iter()
            .zip(before)
            .map(|(x, y)| (x - f64::from(y)).abs())
            .sum();
        assert!(l1 <= 0.02 && sum_error <= 2. * f64::from(f32::EPSILON));
        assert!(stored.iter().all(|x| (0.02..=0.35).contains(x)));
        let gate = json!({"at":t,"pending":pending,"elapsed":elapsed,"reason":reason,
            "new_pending":self.values.waiting,"update":self.weights.last().filter(|_|changed),
            "previous":before.map(f64::from),"current":stored,"f32_bits":value.learned_weights.map(f32::to_bits),
            "l1":l1,"sum_error":sum_error,
            "credit_cursor":self.values.cursor,"trained":trained});
        if matches!(
            t,
            599_000 | 599_999 | 600_000 | 600_001 | 600_002 | 1_200_000 | 1_201_000
        ) {
            match t {
                599_000 | 599_999 => assert_eq!((pending, changed), (20, false)),
                600_000 | 1_201_000 => {
                    assert_eq!((pending, changed), (20, true));
                    assert_ne!(before, value.learned_weights);
                }
                600_001 | 600_002 => assert_eq!((pending, changed), (0, false)),
                _ => assert_eq!((pending, changed), (19, false)),
            }
            self.cuts.push(gate.clone());
        }
        let contexts = checks::histories(p, core, &self.episodes);
        let entry = self.records.last().filter(|e| e.received_sim_ms == t);
        let credit = self.annotate(s, entry);
        let forecast=self.action.as_ref().map(|a|{
            let f=&s.head.forecasts[&a.id];
            json!({"intent":a.receipt.intent,"features":f.features,"model":f.read_model,"revision":f.read_revision,
                "forecast":f.forecast,"mask":f.mask,"result":f.result.as_ref().map(|r|(&r.input_id,&r.input_sha256,r.after,r.sequence))})
        });
        let applied: Vec<_> = self
            .episodes
            .iter()
            .filter(|e| e.grounding.received_sim_ms == t)
            .map(|e| {
                let slot = p
                    .places
                    .iter()
                    .position(|x| x == &e.destination.target)
                    .unwrap();
                json!([
                    slot,
                    e.destination.context,
                    e.intent,
                    e.method,
                    e.receipt_sha256,
                    e.events,
                    e.grounding
                ])
            })
            .collect();
        self.mapped = json!({"step":step,"gate":gate,"choice":self.choice,"forecast":forecast,"credit":credit,
            "evidence":applied,"state":value,"history":contexts});
        if matches!(step, Some(Step::Receive(_))) {
            self.contrast.push(json!({"effect":self.action.as_ref().unwrap().receipt.after,"value":entry.unwrap().record.measurements[0],
                "salience":value.history_salience,"counts":value.axis_evidence_counts,"signed":contexts[0][0]["predicted_outcome"],
                "confidence":contexts[0][0]["confidence_by_axis"]}));
        }
        Ok(
            json!({"revision":s.revision,"at":t,"step":step,"input":s.input_id,"input_sha256":s.input_sha256,
            "gate":gate,"credit":credit,"forecast":forecast,"value":value,"observed_mask":value.observed_axis_mask(),
            "status":value.empirical_status(),"head_events":s.events,"head_candidate":s.head.candidate,
            "decision":s.head.decisions.last().filter(|d|d.sim_ms==t)}),
        )
    }
}
fn verify(url: &str, name: &str, p: &Profile, dir: &Path) -> Result<Value> {
    let r = Resident::open(url, p)?;
    assert!(r.complete());
    let n = r.frame().revision;
    assert_eq!(n as usize, p.schedule.len() + 1);
    let mut db = Client::connect(url, NoTls)?;
    let mut store = Store::connect(url)?;
    let scope = scope(p);
    let count: i64 = db
        .query_one(
            "SELECT count(*) FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2",
            &[&scope.agent_id, &scope.branch_id],
        )?
        .get(0);
    assert_eq!(count, n);
    world::archive(url, p, dir)?;
    let mut a = Audit::new(p);
    let log = |file: &str| fs::File::create(dir.join(format!("{file}.jsonl"))).map(BufWriter::new);
    let (mut frames, mut inputs, mut world, mut mapped, mut ledger) = (
        log("frames")?,
        log("inputs")?,
        log("world")?,
        log("mapped")?,
        log("ledger")?,
    );
    for rev in 1..=n {
        let f = store.frame(scope, Some(rev))?.unwrap();
        let state: Snapshot = serde_json::from_slice(&f.state)?;
        assert_eq!(state.head.setup, p.setup);
        assert_eq!(state.revision, rev);
        assert_eq!(state.parent, a.parent);
        assert_eq!(digest(&f.state), f.digest);
        assert_eq!(f.inputs, std::slice::from_ref(&state.input_id));
        let input = store.input(scope, &state.input_id)?.unwrap();
        assert_eq!(sha(&input), state.input_sha256);
        assert!(!String::from_utf8_lossy(&input).contains("observer-only"));
        let core = state.core()?;
        a.choice = Value::Null;
        a.labels.clear();
        if rev == 1 {
            let enrollment: Value = serde_json::from_slice(&input)?;
            assert_eq!(enrollment["profile"], json!(p));
            assert_eq!(state.origin, state.input_sha256);
            a.head.archive(url, p, &state.head)?;
            assert_eq!(state.head.revision, 8);
            assert_eq!(state.head.now_ms, 0);
        } else {
            let (t, step) = p.schedule[(rev - 2) as usize];
            let sample: Sample = serde_json::from_slice(&input)?;
            assert_eq!(input, serde_json::to_vec(&sample)?);
            assert_eq!((sample.time, sample.step), (t, step));
            assert_eq!(state.head.now_ms, t);
            assert_eq!(sample.id, state.input_id);
            let prev = a.prior.as_ref().unwrap();
            assert_eq!(state.origin, prev.origin);
            assert_eq!(
                state.trace["choice"]["previous_weights"],
                json!(prev.core()?.ledger().state().learned_weights.map(f64::from))
            );
            assert_eq!(state.trace["sim_ms"], t);
            a.step = Some(step);
            if let Step::Select { exposed } = step {
                a.select(p, &mut db, &f, &state, exposed)?;
                let receipt = &a.action.as_ref().unwrap().receipt;
                writeln!(
                    world,
                    "{}",
                    json!({"intent":receipt.intent,
                    "world_and_confirmation_hex":hex::encode(serde_json::to_vec(receipt)?),
                    "receipt_sha256":head::hash(receipt)?,"receipt":receipt})
                )?;
            }
            let request = &a.action.as_ref().unwrap().receipt.intent.request;
            assert_eq!(
                sample.id,
                match step {
                    Step::Activity => format!("accept.{request}"),
                    Step::Receive(_) => format!("result.{request}"),
                    _ => format!("sample.{}.{rev}", p.prefix),
                }
            );
            a.transition(&state, &sample)?;
            a.record(&sample, &state, &core, dir, name == "noted")?;
        }
        let mut row = a.check(p, &state, &core)?;
        row["frame_sha256"] = json!(hex::encode(f.digest));
        row["writer_epoch"] = json!(f.writer_epoch);
        writeln!(ledger, "{row}")?;
        writeln!(mapped, "{}", a.mapped)?;
        frames.write_all(&f.state)?;
        frames.write_all(b"\n")?;
        inputs.write_all(&input)?;
        inputs.write_all(b"\n")?;
        a.parent = Some(hex::encode(f.digest));
        a.prior = Some(state);
    }
    for stream in [
        &mut frames,
        &mut inputs,
        &mut world,
        &mut ledger,
        &mut mapped,
    ] {
        stream.flush()?;
    }
    world::audit_register(url, scope, &a.body)?;
    assert_eq!(a.head.issued, a.body.sequence as usize);
    assert_eq!(a.head.labels.len(), a.values.n as usize + 4);
    assert_eq!(
        a.episodes.len(),
        a.prior
            .as_ref()
            .unwrap()
            .core()?
            .ledger()
            .state()
            .axis_evidence_counts
            .iter()
            .sum::<u64>() as usize
            * 2
    );
    match name {
        "noted" | "control" | "names" | "places" => {
            assert_eq!(
                (
                    a.values.n,
                    a.values.updates,
                    a.head.issued,
                    a.episodes.len(),
                    a.cuts.len()
                ),
                (40, 2, 43, 84, 7)
            );
            assert_eq!(a.head.trains, 3);
        }
        "gate" => assert_eq!((a.values.n, a.values.updates, a.cuts.len()), (22, 1, 3)),
        "early" | "gapless" => assert_eq!((a.values.n, a.head.trains, a.head.issued), (1, 1, 3)),
        "fast" | "slow" => assert_eq!((a.values.n, a.head.issued), (2, 2)),
        "absent" => assert_eq!((a.values.n, a.head.issued), (1, 2)),
        "peer" => assert_eq!((a.values.n, a.head.issued), (1, 1)),
        _ => return Err("unknown plan".into()),
    }
    if name == "noted" {
        probes::negatives(&a.episodes, &a.records, dir)?;
        ensure(
            dir.join("direct-bindings.json").is_file(),
            "binding probe missing",
        )?;
    }
    save(dir, "episodes", &a.episodes)?;
    checks::read_index(dir, p, &a.episodes)?;
    save(dir, "contrast", &a.contrast)?;
    save(dir, "boundaries", &a.cuts)?;
    let summary = json!({"case":name,"frames":n,"effects":a.head.issued,"outcomes":a.values.n,
        "weight_updates":a.values.updates,"trains":a.head.trains,"groundings":a.episodes.len()});
    println!("{summary}");
    Ok(summary)
}

// The first pair of actions is identical in all three cases. The issue hash
// binds the whole plan, so compare the actual sources behind that hash.
fn closure(dir: &Path, p: &Profile) -> Result<Value> {
    let raw = fs::read_to_string(dir.join("frames.jsonl"))?;
    let frames: Vec<_> = raw.lines().collect();
    let pos = p
        .schedule
        .iter()
        .position(|(_, step)| *step == Step::Receive(Reading::NoCause))
        .unwrap()
        + 1;
    let before: Snapshot = serde_json::from_str(frames[pos - 1])?;
    let closed: Snapshot = serde_json::from_str(frames[pos])?;
    let next: Snapshot = serde_json::from_str(frames[pos + 1])?;
    let rejected: Snapshot = serde_json::from_str(frames[pos + 2])?;
    let issue = closed.latest.as_ref().unwrap();
    let key = head::hash(issue)?;
    let forecast = &closed.head.forecasts[&key];
    assert_eq!(forecast.mask, Some(Mask::Unknown));
    assert!(forecast.result.is_none());
    assert!(matches!(next.events[0], Event::Issue { .. }));
    assert!(rejected.head.candidate.is_none());
    let at_gate = if closed.head.now_ms == 60_000 {
        &closed
    } else {
        &next
    };
    assert_eq!(at_gate.head.now_ms, 60_000);
    assert_eq!(at_gate.events.last(), Some(&Event::Train));
    let pending = at_gate.head.candidate.as_ref().unwrap();
    let decision = &rejected.head.decisions[0];
    assert_eq!(&decision.candidate, pending);
    assert!(!decision.applied_in_research);
    let candidate = &at_gate.head.candidates[pending];
    let fresh = &before.head.fresh[0];
    assert_eq!(candidate.fresh.len(), 32);
    assert!(candidate.fresh.iter().all(|x| x == fresh));
    let teacher = &before.head.forecasts[fresh];
    let next_intent = &next.latest.as_ref().unwrap().intent;
    let value = closed.core()?.ledger().state().clone();
    assert_eq!(value.total_unique_credited_outcomes, 1);
    assert_eq!(value.axis_evidence_counts, [1, 0, 0, 0, 0, 0, 1, 0]);
    Ok(
        json!({"original":issue.intent,"mask":forecast.mask,"reason":closed.reason,"prior":before.head.active,
        "history":value.history_salience,"counts":value.axis_evidence_counts,
        "teacher_input":teacher.result.as_ref().unwrap().input_sha256,
        "trained_artifact":candidate.artifact,"replay":candidate.replay,"heldout":candidate.heldout,
        "next_body":next_intent.observation,"next_action":next_intent.selected}),
    )
}

pub fn compare(root: &Path, out: &Path, cases: &BTreeMap<&str, Profile>) -> Result<()> {
    let mut persisted = vec![];
    for (&name, p) in cases {
        let url = cluster::url(root, if name == "peer" { "noted" } else { name })?;
        if name == "control" {
            let row = Client::connect(&url, NoTls)?
                .query_one("SELECT to_regnamespace('emo_annotation') IS NULL", &[])?;
            assert!(row.get::<_, bool>(0));
        }
        persisted.push(verify(&url, name, p, &out.join(name))?);
    }
    let read = |case: &str, file: &str| fs::read(out.join(case).join(file));
    let mut comparisons = vec![];
    let main = closure(&out.join("noted"), &cases["noted"])?;
    for name in ["early", "gapless"] {
        assert_eq!(main, closure(&out.join(name), &cases[name])?);
    }
    comparisons.push(json!({"matched_closures":["noted","early","gapless"],"common":main}));
    for file in [
        "frames.jsonl",
        "inputs.jsonl",
        "world.jsonl",
        "archive.jsonl",
        "ledger.jsonl",
        "episodes.json",
        "mapped.jsonl",
    ] {
        let bytes = read("noted", file)?;
        ensure(
            read("control", file)? == bytes,
            "annotation control mismatch",
        )?;
        comparisons
            .push(json!({"noted_equals_control":file,"bytes":bytes.len(),"sha256":sha(&bytes)}));
    }
    for name in ["names", "places"] {
        let bytes = read(name, "mapped.jsonl")?;
        ensure(
            bytes == read("noted", "mapped.jsonl")?,
            "inverse mapping mismatch",
        )?;
        comparisons.push(json!({"inverse_mapping":name,"sha256":sha(&bytes)}));
    }
    let fast: Value = serde_json::from_slice(&read("fast", "contrast.json")?)?;
    let absent: Value = serde_json::from_slice(&read("absent", "contrast.json")?)?;
    assert_eq!(
        read("fast", "contrast.json")?,
        read("slow", "contrast.json")?
    );
    assert_eq!(fast[0], absent[0]);
    assert_eq!(fast[1]["effect"], absent[1]["effect"]);
    let start = fast[0]["salience"][0].as_f64().unwrap();
    assert!(start > 0.);
    assert_eq!(fast[1]["value"]["value"], 0.);
    assert!(absent[1]["value"].is_null());
    assert_eq!(absent[1]["salience"][0], start);
    assert_eq!(fast[1]["salience"][0], start * 0.95);
    save(
        out,
        "summary",
        &json!({"mode":"REFERENCE_ONLY","persisted_cases":persisted.len(),"persisted":persisted,"comparisons":comparisons,
        "direct":{"cross_scope_receipt_refusals":1,"core_copies":2,"index_refusals":5,"credit_refusals":2},
        "restricted_session":{"notes":2,"refusals":2,"new_labels":0,"credits":0},
        "spacing":{"same_measurements_and_ema":true,"before":start,"missing":start,"measured_zero":start*0.95}}),
    )
}
