#[path = "learning.rs"]
mod learning;
use super::*;
use emo_online_head::{self as head, Mask};
use learning::{HeadCheck, ValueCheck, close, deficit};
use serde_json::Value;
use std::io::{BufWriter, Write};
use value_formation::ledger::{AxisDecision, LedgerError, Provenance, Status};

fn check_choice(
    p: &Profile,
    issue: &Issue,
    choice: &Value,
    previous: [f32; 8],
    exposed: bool,
) -> Value {
    let e = issue.intent.observation.energy;
    let pressure = [
        2. * deficit(e) - 0.2,
        if exposed { 0.12 } else { -0.2 },
        -0.25,
        0.,
        -0.25,
        -0.25,
        -0.25,
        -0.25,
    ];
    let raw: [f64; 8] = std::array::from_fn(|i| f64::from(previous[i]) * pressure[i].exp());
    let scores = [
        0.98 * raw[0] / raw.iter().sum::<f64>(),
        0.97 * raw[1] / raw.iter().sum::<f64>(),
    ];
    let selected = usize::from(scores[1] > scores[0]);
    assert_eq!(issue.intent.selected, ["recover", "avoid-loss"][selected]);
    assert_eq!(issue.selected_id, p.names[selected]);
    assert_eq!(choice["selected"], issue.selected_id);
    let mut mapped = [0.; 2];
    for row in choice["ranking"].as_array().unwrap() {
        let slot = p.names.iter().position(|id| row["id"] == *id).unwrap();
        assert_eq!(row["admissible"], true);
        mapped[slot] = row["score"].as_f64().unwrap();
        close(mapped[slot], scores[slot]);
    }
    json!({"scores":mapped,"selected":selected,"forecast":issue.forecast,"features":issue.features})
}
fn world(
    db: &mut postgres::Client,
    p: &Profile,
    issue: &Issue,
    previous: &Observation,
) -> Result<Receipt> {
    let i = &issue.intent;
    assert_eq!(
        (&i.agent, &i.branch),
        (&p.setup.fresh.agent, &p.setup.fresh.branch)
    );
    assert_eq!(&i.observation, previous);
    let row=db.query_one("SELECT o.payload, r.evidence, d.evidence,r.sequence FROM emo_reference_world.receipts r
        JOIN emo_store.outbound_messages o ON (r.agent,r.branch,r.action_id)=(o.agent_id,o.branch_id,o.message_id)
        JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
        JOIN emo_store.dispatch_receipts d USING(agent_id,branch_id,message_id)
        WHERE r.agent=$1 AND r.branch=$2 AND o.revision=$3 AND o.message_id=$4",
        &[&i.agent,&i.branch,&i.revision,&i.message_id])?;
    assert_eq!(row.get::<_, &[u8]>(0), serde_json::to_vec(i)?);
    let bytes: &[u8] = row.get(1);
    assert_eq!(bytes, row.get::<_, &[u8]>(2));
    let r: Receipt = serde_json::from_slice(bytes)?;
    assert_eq!(r.intent, *i);
    assert_eq!(r.intent_sha256, head::hash(i)?);
    assert_eq!(r.after.sequence, previous.sequence + 1);
    assert_eq!(row.get::<_, i64>(3), r.after.sequence);
    assert_eq!(
        r.after.energy,
        previous.energy + if i.selected == "recover" { 1 } else { -1 }
    );
    Ok(r)
}
fn conflict(core: &value_formation::meaning::ReferenceCore) -> Result<()> {
    let mut ledger = core.ledger().clone();
    let mut record = ledger.record_journal().last().unwrap().record.clone();
    record.measurements[0].as_mut().unwrap().value = 0.75;
    let bytes = postcard::to_allocvec(&ledger)?;
    assert!(matches!(
        ledger.commit(300, &[record]),
        Err(LedgerError::RecordConflict(_))
    ));
    assert_eq!(postcard::to_allocvec(&ledger)?, bytes);
    Ok(())
}
pub fn verify(url: &str, p: &Profile, out: &Path, label: &str) -> Result<()> {
    use Step::*;
    let r = Resident::open(url, p)?;
    assert!(r.complete());
    let mut db = postgres::Client::connect(url, postgres::NoTls)?;
    // Independent observer evidence includes the censored cases. It is
    // exported outside the resident, after the final learning commit.
    let mut world_log = BufWriter::new(fs::File::create(out.join(format!("{label}-world.jsonl")))?);
    for source in [&p.setup.fresh, &p.setup.replay, &p.setup.heldout] {
        for row in db.query(
            "SELECT evidence FROM emo_reference_world.receipts
            WHERE agent=$1 AND branch=$2 ORDER BY sequence",
            &[&source.agent, &source.branch],
        )? {
            let bytes: &[u8] = row.get(0);
            world_log.write_all(bytes)?;
            world_log.write_all(b"\n")?;
        }
    }
    world_log.flush()?;
    let s = scope(p);
    let mut store = Store::connect(url)?;
    let mut checks = ValueCheck::default();
    let mut head = HeadCheck::default();
    let mut previous = [0.125; 8];
    let mut observation = Observation {
        sequence: 0,
        energy: p.initial_energy,
    };
    let mut last_receipt = None;
    let mut exposed = false;
    let mut parent = None;
    let mut head_revision = 0;
    let mut mapped = vec![];
    let mut digests = vec![];
    let mut boundaries = vec![];
    let mut log = BufWriter::new(fs::File::create(out.join(format!("{label}.jsonl")))?);
    for rev in 1..=r.frame().revision {
        let f = store.frame(s, Some(rev))?.unwrap();
        let state: Snapshot = serde_json::from_slice(&f.state)?;
        assert_eq!(state.parent, parent);
        let input = store.input(s, &state.input_id)?.unwrap();
        assert_eq!(hex::encode(digest(&input)), state.input_sha256);
        assert!(!String::from_utf8_lossy(&input).contains("observer-mark"));
        let core = state.core()?;
        let h = &state.head;
        let ledger = core.ledger();
        let value = ledger.state();
        let mut choice = Value::Null;
        let mut step = None;
        let mut at = 0;
        let old_cursor = checks.cursor;
        let old_count = checks.n;
        if rev == 1 {
            head.archive(url, p, h)?;
            assert_eq!(h.revision, 8);
        } else {
            let (time, expected) = p.schedule[(rev - 2) as usize];
            let sample: Sample = serde_json::from_slice(&input)?;
            assert_eq!((sample.time, sample.step), (time, expected));
            assert_eq!(sample.id, state.input_id);
            step = Some(expected);
            at = time;
            assert_eq!(
                state.trace["choice"]["previous_weights"],
                json!(previous.map(f64::from))
            );
            let issue = state.latest.as_ref().unwrap();
            let id = head::hash(issue)?;
            let forecast = &h.forecasts[&id];
            if !matches!(expected, Select { .. } | Advance | Reconsider) {
                checks.cursor += 1;
            }
            let entry = ledger.record_journal().last();
            match expected {
                Select { exposed: x } => {
                    exposed = x;
                    let Evidence::Scene(scene) = sample.evidence else {
                        panic!("scene absent")
                    };
                    assert_eq!(observation, scene);
                    assert_eq!(issue.intent.observation, scene);
                    assert_eq!(issue.intent.revision, rev);
                    assert_eq!(issue.intent.sim_ms, time);
                    assert_eq!(issue.policy_parent, parent.clone().unwrap());
                    assert_eq!(issue.scene_id, sample.id);
                    assert_eq!(issue.read_revision, head_revision);
                    assert_eq!(issue.read_head, h.active);
                    assert_eq!(forecast.read_model, h.active);
                    assert_eq!(forecast.read_revision, head_revision);
                    assert_eq!(forecast.selection.frame, id);
                    assert_eq!(forecast.selection.before, scene.energy);
                    assert_eq!(forecast.selection.scope, p.setup.fresh);
                    assert_eq!(forecast.selection.sim_ms, time);
                    assert!(forecast.result.is_none() && forecast.mask.is_none());
                    assert_eq!(
                        forecast.features,
                        if issue.intent.selected == "recover" {
                            [1., 0.]
                        } else {
                            [0., 1.]
                        }
                    );
                    assert_eq!(issue.features, forecast.features);
                    assert_eq!(issue.forecast, 0.);
                    assert_eq!(forecast.forecast, issue.forecast);
                    head.issued += 1;
                    choice = check_choice(p, issue, &state.trace["choice"], previous, x);
                }
                Receive(q) => {
                    let receipt = world(&mut db, p, issue, &observation)?;
                    let e = entry.unwrap();
                    let change = receipt.after.energy - observation.energy;
                    let body = deficit(observation.energy) - deficit(receipt.after.energy);
                    assert_eq!(e.record.measured_at_sim_ms, issue.intent.sim_ms);
                    assert_eq!(e.received_sim_ms, time);
                    match q {
                        Reading::Missing | Reading::NoCause => {
                            if q == Reading::Missing {
                                assert!(matches!(sample.evidence, Evidence::Gap(Mask::Censored)));
                                assert_eq!(e.record.status, Status::Censored);
                                assert_eq!(forecast.mask, Some(Mask::Censored));
                            } else {
                                let Evidence::Unlinked { before, after } = sample.evidence else {
                                    panic!("missing unlinked change")
                                };
                                assert_eq!(
                                    (before, after),
                                    (observation.clone(), receipt.after.clone())
                                );
                                assert_eq!(e.record.status, Status::Unknown);
                                assert_eq!(forecast.mask, Some(Mask::Unknown));
                            }
                            assert!(e.record.event_ids.is_empty());
                            assert!(!e.record.new_evidence_credit);
                            assert!(e.record.measurements.iter().all(Option::is_none));
                            assert!(state.reason.is_some());
                        }
                        _ => {
                            let Evidence::World(raw) = &sample.evidence else {
                                panic!("no signed observation")
                            };
                            assert_eq!(raw, &receipt);
                            assert_eq!(e.record.status, Status::Confirmed);
                            assert_eq!(
                                e.record.eligible,
                                [true, false, false, false, false, false, false, false]
                            );
                            assert_eq!(e.record.record_id, sample.id);
                            assert_eq!(e.record.event_ids.iter().collect::<Vec<_>>(), [&sample.id]);
                            let m = e.record.measurements[0].as_ref().unwrap();
                            close(m.value, body);
                            assert!(e.record.measurements[1..].iter().all(Option::is_none));
                            if q == Reading::NoConfidence {
                                assert_eq!(m.confidence, 0.);
                                assert_eq!(e.decisions[0], AxisDecision::ZeroConfidence);
                                assert_eq!(forecast.mask, Some(Mask::Censored));
                            } else {
                                let c = if q == Reading::Low { 0.25 } else { 1. };
                                assert_eq!(m.confidence, c);
                                assert_eq!(e.decisions[0], AxisDecision::Applied);
                                assert!(e.counted_outcome);
                                assert_eq!(e.canonical.as_ref(), Some(&e.record.outcome_id));
                                checks.credit(issue, at, 0, body, c, exposed);
                                head.fresh.push(id.clone());
                                assert!(head.labels.insert(id.clone(), change).is_none());
                                let observed = forecast.result.as_ref().unwrap();
                                assert_eq!(observed.parent, id);
                                assert_eq!(observed.input_id, sample.id);
                                assert_eq!(observed.input_sha256, state.input_sha256);
                                assert_eq!(observed.sim_ms, issue.intent.sim_ms);
                                assert_eq!(observed.revision, forecast.selection.revision + 1);
                                assert_eq!(observed.frame, head::hash(&(&sample, &id))?);
                                assert_eq!(forecast.mask, None);
                                if q == Reading::Low {
                                    conflict(&core)?;
                                    assert_eq!(
                                        (observation.energy, receipt.after.energy),
                                        (400, 399)
                                    );
                                    close(body, -0.0007509375);
                                }
                            }
                        }
                    }
                    observation = receipt.after.clone();
                    last_receipt = Some(receipt);
                }
                Reconsider | Alias | Activity => {
                    let Evidence::World(raw) = &sample.evidence else {
                        panic!("missing redelivery")
                    };
                    assert_eq!(Some(raw), last_receipt.as_ref());
                    let e = entry.unwrap();
                    assert_eq!(
                        e.canonical,
                        Some(format!("outcome.{}", issue.intent.request))
                    );
                    if expected != Reconsider {
                        assert!(!e.counted_outcome);
                        assert_eq!(
                            e.record.outcome_id,
                            format!("alias.{}", issue.intent.request)
                        );
                    }
                    if expected == Alias {
                        assert_eq!(e.decisions[0], AxisDecision::AlreadyCredited);
                    }
                    if expected == Activity {
                        assert_eq!(e.decisions[0], AxisDecision::Missing);
                        assert_eq!(e.decisions[6], AxisDecision::Applied);
                        assert_eq!(e.record.event_ids.len(), 2);
                        checks.credit(issue, time, 6, 1., 1., exposed);
                    }
                }
                Advance => assert!(matches!(sample.evidence, Evidence::Clock)),
                _ => {
                    let e = entry.unwrap();
                    assert_eq!(e.record.status, Status::Unknown);
                    assert!(!e.record.new_evidence_credit);
                    assert!(e.record.measurements.iter().all(Option::is_none));
                    assert!(state.reason.is_some());
                    if expected == Unknown {
                        assert_eq!(forecast.mask, Some(Mask::Unknown));
                        assert!(forecast.result.is_none() && state.open);
                    } else {
                        let Evidence::Statement { provenance, text } = sample.evidence else {
                            panic!("missing statement")
                        };
                        assert!(!text.is_empty());
                        assert_eq!(provenance, e.record.provenance);
                        assert_eq!(
                            provenance,
                            match expected {
                                Hear => Provenance::Observed,
                                SelfReport => Provenance::SelfReport,
                                Infer => Provenance::Inferred,
                                Recall => Provenance::Recalled,
                                Imagine => Provenance::Simulated,
                                _ => unreachable!(),
                            }
                        );
                    }
                }
            }
        }
        let fresh_before = head.fresh.len();
        let waiting_before = checks.waiting;
        let trained = head.check(&state, at)?;
        let weighted = checks.check(p, at, &core, previous);
        if trained || weighted || matches!(at, 59_999 | 120_000 | 658_999 | 1_200_000 | 1_232_000) {
            let row = json!({"at":at,"fresh":fresh_before,"waiting":waiting_before,"head":trained,"weight":weighted});
            println!("{label} {row}");
            boundaries.push(row);
        }
        assert_eq!(head_revision + state.events.len() as u64, h.revision);
        head_revision = h.revision;
        previous = value.learned_weights;
        let records = &ledger.record_journal()[old_cursor..];
        let masks = records
            .iter()
            .map(|e| (&e.decisions, e.counted_outcome))
            .collect::<Vec<_>>();
        let contexts = [false, true].map(|x| {
            p.destinations(x).map(|target| {
                core.significance(&target).map(|m| {
                    json!([
                        m.predicted_outcome,
                        m.confidence_by_axis,
                        m.observed_axis_mask,
                        m.evidence_count_by_axis
                    ])
                })
            })
        });
        mapped.push(json!([
            step,
            choice,
            value,
            masks,
            contexts,
            checks.n - old_count,
            h.fresh.len(),
            trained,
            weighted
        ]));
        let sha = hex::encode(f.digest);
        parent = Some(sha.clone());
        digests.push(sha.clone());
        let row = json!({"revision":rev,"epoch":f.writer_epoch,"sha256":sha,"parent":state.parent,"input":serde_json::from_slice::<Value>(&input)?,
            "input_sha256":state.input_sha256,"issue":state.latest,"trace":state.trace,"records":records,"reason":state.reason,
            "credit_cursor":checks.cursor,"value":value,"contexts":contexts,"update":ledger.weight_journal().last().filter(|_|weighted),
            "head":{"revision":h.revision,"events":state.events,"active":h.active,"fresh":h.fresh,"replay":h.replay,
            "replay_cursor":h.replay_cursor,"last_training_ms":h.last_training_ms,"blocker":h.training_blocker(),
            "candidate":h.candidate.as_ref().map(|id|(&h.candidates[id],&h.versions[&h.candidates[id].artifact])),
            "decision":h.decisions.last().filter(|d|d.sim_ms==at)}});
        writeln!(log, "{row}")?;
    }
    log.flush()?;
    let row=db.query_one("SELECT sequence,energy,(SELECT count(*) FROM emo_reference_world.receipts WHERE agent=$1 AND branch=$2)
        FROM emo_reference_world.registers WHERE agent=$1 AND branch=$2",&[&s.agent_id,&s.branch_id])?;
    assert_eq!(
        (
            row.get::<_, i64>(0),
            row.get::<_, i32>(1),
            row.get::<_, i64>(2)
        ),
        (
            observation.sequence,
            observation.energy,
            observation.sequence
        )
    );
    assert_eq!(observation.sequence as usize, head.issued);
    assert_eq!(store.outbox(s, None)?.len(), head.issued);
    assert!(store.pending_inputs(s)?.is_empty());
    let counts = (checks.n, checks.updates, head.trains, head.issued);
    match label {
        "edge" => assert_eq!(counts, (2, 0, 0, 3)),
        "zero" => {
            assert_eq!(counts, (20, 1, 1, 20));
            assert_eq!(previous, [0.125; 8]);
        }
        _ => {
            assert_eq!(counts, (72, 2, 5, 75));
            assert_eq!(boundaries.len(), 11);
            assert_ne!(previous, [0.125; 8]);
        }
    }
    let comparison = serde_json::to_vec(&mapped)?;
    let hashes = serde_json::to_vec(&digests)?;
    if label == "recovered" {
        assert_eq!(hashes, fs::read(out.join("continuous-hashes.json"))?);
    }
    if matches!(label, "recovered" | "permutation") {
        assert_eq!(comparison, fs::read(out.join("continuous-mapped.json"))?);
    }
    fs::write(out.join(format!("{label}-mapped.json")), comparison)?;
    fs::write(out.join(format!("{label}-hashes.json")), hashes)?;
    println!(
        "checked {label} frames={} results={} weights={} train={} effects={}",
        digests.len(),
        checks.n,
        checks.updates,
        head.trains,
        head.issued
    );
    Ok(())
}
