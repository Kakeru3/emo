//! D-T04p-02. Independent oracle for one amendment of an accepted offer.
//! Permute first, filter by both clocks, then look backwards at every prefix.
//! These fixtures have at most four votes or original-bound observations.
use commitments::{
    Action, Append, Change, Clock, Consent, Deadline, Event, Finding, Id, Journal, Mark, Position,
    ProposalStatus::{Agreed, Ambiguous, Awaiting, Declined},
    Receipt, Status, TimeBasis, UnboundReason, View, Vote,
    Vote::{Assent, Decline, Defer},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    process::Command,
    sync::OnceLock,
};

fn id(s: &str) -> Id {
    Id::new(s).unwrap()
}

fn clock((world_ms, ai_ms): (u64, u64)) -> Clock {
    Clock { world_ms, ai_ms }
}

fn on_time(at: Clock, deadline: Deadline) -> bool {
    let t = match deadline.time_basis {
        TimeBasis::AiLogical => at.ai_ms,
        TimeBasis::WorldSim => at.world_ms,
    };
    t <= deadline.due_ms
}

fn permutations<T>(items: &mut [T], start: usize, visit: &mut impl FnMut(&[T])) {
    if start == items.len() {
        visit(items);
    }
    for i in start..items.len() {
        items.swap(start, i);
        permutations(items, start + 1, visit);
        items.swap(start, i);
    }
}

type Batch<'a> = Vec<&'a Event>;

fn admissible(order: &[Batch<'_>]) -> bool {
    for (i, earlier) in order.iter().enumerate() {
        let first = earlier[0].occurred;
        for later in &order[i + 1..] {
            let second = later[0].occurred;
            if first != second && first.world_ms >= second.world_ms && first.ai_ms >= second.ai_ms {
                return false;
            }
        }
    }
    true
}

// A silent party has no position. Keep every equally strong source in a batch.
fn latest(prefix: &[Batch<'_>], speaker: &Id) -> Option<Position> {
    for batch in prefix.iter().rev() {
        for vote in [Decline, Defer, Assent] {
            let mut events: Vec<_> = batch
                .iter()
                .filter(|e| {
                    &e.actor == speaker
                        && matches!(e.action, Action::Respond { vote: v, .. } if v == vote)
                })
                .map(|e| e.event_id.clone())
                .collect();
            if !events.is_empty() {
                events.sort();
                return Some(Position { vote, events });
            }
        }
    }
    None
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Answer {
    consent: Consent,
    current: Id,
    findings: BTreeMap<Id, Option<UnboundReason>>,
    precluded_by: BTreeMap<Id, Vec<Id>>,
}

fn evaluate(order: &[Batch<'_>], required: &[Id], due: Deadline) -> Answer {
    let positions = |prefix: &[Batch<'_>]| -> BTreeMap<_, _> {
        required
            .iter()
            .filter_map(|speaker| latest(prefix, speaker).map(|p| (speaker.clone(), p)))
            .collect()
    };
    let mut consent = Consent {
        status: Awaiting,
        agreed_at: None,
        witnesses: vec![],
        latest: positions(order),
    };
    let mut agreement = None;
    for i in 0..order.len() {
        let now = positions(&order[..=i]);
        let refused = now.values().any(|p| p.vote == Decline);
        if refused {
            consent.status = Declined;
        } else if now.len() == required.len() && now.values().all(|p| p.vote == Assent) {
            consent.status = Agreed;
            consent.agreed_at = Some(order[i][0].occurred);
            agreement = Some(i);
        } else {
            continue;
        }
        consent.witnesses = now
            .into_values()
            .filter(|p| !refused || p.vote == Decline)
            .flat_map(|p| p.events)
            .collect();
        consent.witnesses.sort();
        break;
    }

    let mut findings = BTreeMap::new();
    let mut precluded_by = BTreeMap::new();
    for (i, batch) in order.iter().enumerate() {
        for e in batch {
            let reason = match e.action {
                Action::ObserveMilestone {
                    terms_revision: 1, ..
                } => {
                    if agreement.is_some_and(|end| end <= i) {
                        Some(UnboundReason::SupersededAtOccurrence)
                    } else {
                        if agreement.is_some() && on_time(e.occurred, due) {
                            precluded_by.insert(id("ask"), vec![e.event_id.clone()]);
                        }
                        None
                    }
                }
                Action::ConfirmMiss {
                    terms_revision: 1, ..
                } => consent
                    .agreed_at
                    .filter(|at| on_time(*at, due))
                    .map(|_| UnboundReason::DeadlineSuperseded),
                Action::Respond { .. } => continue,
                _ => panic!("unexpected event {e:?}"),
            };
            findings.insert(e.event_id.clone(), reason);
        }
    }
    let current = if agreement.is_some() && precluded_by.is_empty() {
        id("ask")
    } else {
        id("offer")
    };
    Answer {
        consent,
        current,
        findings,
        precluded_by,
    }
}

fn oracle(rows: &[Receipt], atomic: bool) -> (usize, BTreeSet<Answer>) {
    let Action::Offer { offer } = &rows[0].event.action else {
        panic!()
    };
    let mut batches: Vec<Batch<'_>> = vec![];
    for row in &rows[3..] {
        let e = &row.event;
        if matches!(e.action, Action::Decide { .. }) {
            continue;
        }
        if atomic && let Some(b) = batches.iter_mut().find(|b| b[0].occurred == e.occurred) {
            b.push(e);
        } else {
            batches.push(vec![e]);
        }
    }
    assert!(batches.len() <= 4);
    let mut count = 0;
    let mut answers = BTreeSet::new();
    permutations(&mut batches, 0, &mut |order| {
        if admissible(order) {
            count += 1;
            answers.insert(evaluate(
                order,
                &offer.required_authorizers,
                offer.terms.deadline,
            ));
        }
    });
    assert!(count > 0);
    (count, answers)
}

fn unanimous<T: Eq + Copy>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|other| other == first).then_some(first)
}

// Each case has at most one observation and it always names the original.
// A later deadline on the successor cannot make an old delivery timely.
fn status_for(rows: &[Receipt], now: Clock, answer: &Answer) -> Status {
    let due = if answer.current == id("ask") {
        let Action::Propose {
            change: Change::Replace { terms },
            ..
        } = &rows[2].event.action
        else {
            panic!()
        };
        terms.deadline
    } else {
        let Action::Offer { offer } = &rows[0].event.action else {
            panic!()
        };
        let due = offer.terms.deadline;
        for r in rows {
            if answer.findings.get(&r.event.event_id) == Some(&None) {
                match r.event.action {
                    Action::ConfirmMiss { .. } => return Status::MissedConfirmed,
                    Action::ObserveMilestone { .. } if on_time(r.event.occurred, due) => {
                        return Status::Fulfilled;
                    }
                    _ => {}
                }
            }
        }
        due
    };
    if on_time(now, due) {
        Status::Active
    } else {
        Status::Unknown
    }
}

fn check(rows: &[Receipt], view: &View) {
    assert_eq!(view.interpretation_version, "D-T04p-02");
    if rows.len() < 3 {
        assert_eq!(view.current_terms_revision, (rows.len() == 2).then_some(1));
        assert!(view.state.proposals.is_empty());
        return;
    }
    let (orders, expected) = oracle(rows, true);
    let state = &view.state;
    assert_eq!(state.order_count, orders, "{rows:?}");
    let actual: BTreeSet<_> = state
        .alternatives
        .iter()
        .map(|a| {
            let answer = Answer {
                consent: a.consents[&id("ask")].clone(),
                current: a.current.clone().unwrap(),
                findings: a.findings.clone(),
                precluded_by: a.precluded_by.clone(),
            };
            assert_eq!(
                a.current_status,
                Some(status_for(rows, view.clock, &answer))
            );
            answer
        })
        .collect();
    assert_eq!(actual, expected, "{rows:?}");
    assert_eq!(state.alternatives.len(), expected.len());
    let proposal = &state.proposals[&id("ask")];
    let replies: Vec<_> = rows
        .iter()
        .filter_map(|row| match row.event.action {
            Action::Respond { vote, .. } => Some((Mark::from(row), vote)),
            _ => None,
        })
        .collect();
    assert_eq!(proposal.replies, replies);
    let status = unanimous(expected.iter().map(|a| a.consent.status)).unwrap_or(Ambiguous);
    assert_eq!(proposal.consent, status, "{rows:?}");
    let current = unanimous(
        expected
            .iter()
            .map(|a| if a.current == id("ask") { 2 } else { 1 }),
    );
    assert_eq!(view.current_terms_revision, current, "{rows:?}");
    let current_status = current
        .and_then(|_| unanimous(expected.iter().map(|a| status_for(rows, view.clock, a))))
        .unwrap_or(Status::Contested);
    assert_eq!(view.current_status, Some(current_status), "{rows:?}");
    if let Some(version) = state.versions.get(1) {
        let at = if current == Some(2) {
            unanimous(expected.iter().map(|a| a.consent.agreed_at.unwrap()))
        } else {
            None
        };
        assert_eq!(version.effective_at, at);
        let mut ids = vec![];
        if status == Agreed
            && let Some(witnesses) = unanimous(expected.iter().map(|a| &a.consent.witnesses))
        {
            ids.push(id("ask"));
            ids.extend_from_slice(witnesses);
        }
        assert_eq!(version.agreement_event_ids, ids);
    } else {
        assert_ne!(status, Agreed);
    }
}

fn example() -> &'static [Receipt] {
    static ROWS: OnceLock<Vec<Receipt>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let raw: Value = serde_json::from_str(include_str!("../examples/delivery.json")).unwrap();
        serde_json::from_value(raw["receipts"].clone()).unwrap()
    })
}

fn proposal(required: &[&str]) -> Vec<Receipt> {
    let mut rows = example()[..3].to_vec();
    let roster: Vec<_> = required.iter().map(|s| id(s)).collect();
    let Action::Offer { offer } = &mut rows[0].event.action else {
        panic!()
    };
    offer.required_authorizers.clone_from(&roster);
    let ask = &mut rows[2];
    let Action::Propose {
        required_authorizers,
        ..
    } = &mut ask.event.action
    else {
        panic!()
    };
    *required_authorizers = roster;
    ask.received = clock((500, 250));
    ask.event.occurred = ask.received;
    rows
}

fn receive(rows: &mut Vec<Receipt>, at: (u64, u64), event: &str, reply: Option<(&str, Vote)>) {
    let mut r = if let Some((speaker, vote)) = reply {
        let mut r = example()[3].clone();
        r.event.actor = id(speaker);
        let Action::Respond { vote: v, .. } = &mut r.event.action else {
            panic!()
        };
        *v = vote;
        r
    } else {
        let mut r = example()[7].clone();
        let Action::ObserveMilestone { terms_revision, .. } = &mut r.event.action else {
            panic!()
        };
        *terms_revision = 1;
        r
    };
    r.revision = rows.len() as u64 + 1;
    r.received = clock((1200 + r.revision, 610 + r.revision));
    r.event.occurred = clock(at);
    r.event.event_id = id(event);
    r.event.evidence_ref = id(&format!("e.{event}"));
    rows.push(r);
}

fn exercise(rows: &[Receipt]) -> View {
    let mut j = Journal::new(rows[0].event.scope.clone()).unwrap();
    for r in rows {
        assert_eq!(j.append(r.clone()).unwrap(), Append::Recorded);
    }
    let view = j.at_revision(j.head()).unwrap();
    check(rows, &view);
    view
}

#[test]
fn four_votes_exact_witnesses_and_joint_outcomes() {
    let shapes = [
        [(0, 0), (1, 1), (2, 2), (3, 3)],
        [(0, 0), (1, 2), (2, 1), (3, 3)],
        [(0, 3), (1, 2), (2, 1), (3, 0)],
        [(0, 0), (1, 1), (1, 1), (2, 2)],
        [(0, 2), (1, 1), (1, 1), (2, 0)],
        [(0, 0), (0, 1), (1, 1), (1, 2)],
    ];
    let mut histories = 0;
    let mut orders = 0;
    let parties = ["agent", "pat"];
    let mut rows = proposal(&parties);
    for shape in shapes {
        for mut code in 0..6_usize.pow(4) {
            rows.truncate(3);
            for (i, (w, a)) in shape.into_iter().enumerate() {
                let digit = code % 6;
                code /= 6;
                let speaker = parties[digit / 3];
                let vote = [Assent, Defer, Decline][digit % 3];
                // Reverse ID order exercises same-batch witness ordering.
                receive(
                    &mut rows,
                    (710 + w, 355 + a),
                    &format!("v{}", 4 - i),
                    Some((speaker, vote)),
                );
            }
            orders += exercise(&rows).state.order_count;
            histories += 1;
        }
    }
    assert_eq!((histories, orders), (7776, 45360));
    println!(
        "{histories} four-vote histories, {orders} admissible orders, exact positions, boundaries and witness IDs"
    );
}

// Project actual joint interpretations onto the independent assessment's four columns.
fn outcomes(view: &View) -> Value {
    let original = &view.state.versions[0];
    let mut results = vec![];
    for a in &view.state.alternatives {
        let c = &a.consents[&id("ask")];
        let standing = match c.status {
            Agreed => "effective",
            Declined => "refused",
            Awaiting => "awaiting",
            other => panic!("non-terminal alternative {other:?}"),
        };
        let at = c.agreed_at.map(|t| [t.world_ms, t.ai_ms]);
        let binding = match a.findings.first_key_value() {
            None => "unobserved",
            Some((_, Some(_))) => "unbound",
            Some((event, None)) => {
                let finding = original
                    .findings
                    .iter()
                    .map(|(m, f)| (m, f))
                    .chain(original.unbound_findings.iter().map(|(m, f, _)| (m, f)))
                    .find(|(m, _)| m.event_id == *event)
                    .unwrap()
                    .1;
                match finding {
                    Finding::Delivered { on_time: true, .. } => "old_on_time",
                    Finding::Delivered { on_time: false, .. } => "old_late",
                    Finding::Missed { .. } => "old_miss",
                    _ => panic!("unexpected observation"),
                }
            }
        };
        let obligation = if a.current == Some(id("ask")) {
            "successor"
        } else if binding == "old_on_time" {
            "original_fulfilled"
        } else {
            "original"
        };
        results.push(json!([standing, at, obligation, binding]));
    }
    results.sort_by_cached_key(Value::to_string);
    results.dedup();
    Value::Array(results)
}

// Keep the nine independent controls available in ordinary workspace tests.
const CONTROLS: &str = r#"[
{"name":"same_principal_crossed_defer","input":[[[710,355],"a","assent","a+"],[[705,360],"a","defer","a?"],[[850,425],"b","assent","b+"]],"required":["a","b"],"results":[["awaiting",null,"original","unobserved"],["effective",[850,425],"successor","unobserved"]]},
{"name":"two_incomparable_last_assents","input":[[[710,355],"a","assent","a+"],[[705,360],"b","assent","b+"]],"required":["a","b"],"results":[["effective",[705,360],"successor","unobserved"],["effective",[710,355],"successor","unobserved"]]},
{"name":"comparable_reassent_after_defer","input":[[[710,355],"a","assent","a+"],[[705,360],"a","defer","a?"],[[850,425],"b","assent","b+"],[[925,480],"a","assent","a++"]],"required":["a","b"],"results":[["effective",[850,425],"successor","unobserved"],["effective",[925,480],"successor","unobserved"]]},
{"name":"crossed_delivery_vs_effective","input":[[[710,355],"a","assent","a+"],[[705,360],null,"observe_milestone","obs"]],"required":["a"],"results":[["effective",[710,355],"original_fulfilled","old_on_time"],["effective",[710,355],"successor","unbound"]]},
{"name":"exact_delivery_vs_effective","input":[[[710,355],"a","assent","a+"],[[710,355],null,"observe_milestone","obs"]],"required":["a"],"results":[["effective",[710,355],"successor","unbound"]]},
{"name":"crossed_same_principal_yes_refuse_earlier_partner","input":[[[710,355],"a","assent","a+"],[[705,360],"a","decline","a-"],[[600,300],"b","assent","b+"]],"required":["a","b"],"results":[["effective",[710,355],"successor","unobserved"],["refused",null,"original","unobserved"]]},
{"name":"deferral_coarse_tied_with_final_signer","input":[[[710,355],"a","assent","a+"],[[850,425],"a","defer","a?"],[[850,425],"b","assent","b+"]],"required":["a","b"],"results":[["awaiting",null,"original","unobserved"]]},
{"name":"explicit_same_principal_same_tick_yes_and_no","input":[[[710,355],"a","assent","a+"],[[710,355],"a","decline","a-"]],"required":["a"],"results":[["refused",null,"original","unobserved"]]},
{"name":"exact_deadline_delivery_precedes_amendment","input":[[[1100,600],"a","assent","a+"],[[1000,500],null,"observe_milestone","obs"]],"required":["a"],"results":[["effective",[1100,600],"original_fulfilled","old_on_time"]]}
]"#;

#[test]
fn independent_controls_and_coarse_clock_contrast() {
    let controls: Value = serde_json::from_str(CONTROLS).unwrap();
    if let Some(evidence) = assessment() {
        assert_eq!(controls, evidence["independent_new_controls"]);
    }
    let cases = controls.as_array().unwrap();
    assert_eq!(cases.len(), 9);
    let mut coarse_checked = false;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        // 'a' is always the counterparty, including the single-authorizer cases.
        let party = |s: &str| match s {
            "a" => "pat",
            "b" => "agent",
            _ => panic!("unknown principal {s}"),
        };
        let roster: Vec<_> = case["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| party(s.as_str().unwrap()))
            .collect();
        let mut rows = proposal(&roster);
        for entry in case["input"].as_array().unwrap() {
            let at = serde_json::from_value(entry[0].clone()).unwrap();
            let reply = entry[1]
                .as_str()
                .map(|p| (party(p), serde_json::from_value(entry[2].clone()).unwrap()));
            if reply.is_none() {
                assert_eq!(entry[2], "observe_milestone");
            }
            let event = entry[3]
                .as_str()
                .unwrap()
                .replace('+', ".yes")
                .replace('-', ".no")
                .replace('?', ".hold");
            receive(&mut rows, at, &event, reply);
        }
        let view = exercise(&rows);
        let results = outcomes(&view);
        assert_eq!(results, case["results"], "{name}");
        println!("{name} {results}");
        if name == "deferral_coarse_tied_with_final_signer" {
            // A source with no simultaneity guarantee allows both within-tick orders.
            let (count, coarse) = oracle(&rows, false);
            let statuses: BTreeSet<_> = coarse.iter().map(|a| a.consent.status).collect();
            assert_eq!(count, 2);
            assert_eq!(statuses, BTreeSet::from([Agreed, Awaiting]));
            assert_eq!(view.state.proposals[&id("ask")].consent, Awaiting);
            println!("atomic awaiting, coarse {statuses:?}");
            coarse_checked = true;
        }
    }
    assert!(coarse_checked);
    println!("{} independent controls", cases.len());
}

#[test]
fn every_three_party_receipt_order() {
    let mut cases = vec![];
    for pat in [Assent, Defer, Decline] {
        permutations(&mut ["a", "pat", "lee"], 0, &mut |order| {
            let mut rows = proposal(&["agent", "pat", "lee"]);
            for speaker in order {
                let (actor, event, when, vote) = match *speaker {
                    "a" => ("agent", "self.assent", (710, 355), Assent),
                    "pat" => ("pat", "pat.assent", (705, 360), pat),
                    "lee" => ("lee", "lee.assent", (850, 425), Assent),
                    _ => unreachable!(),
                };
                receive(&mut rows, when, event, Some((actor, vote)));
            }
            let after_two = outcomes(&exercise(&rows[..5]));
            let view = exercise(&rows);
            let expected = match pat {
                Assent => Agreed,
                Defer => Awaiting,
                Decline => Declined,
            };
            assert_eq!(view.state.proposals[&id("ask")].consent, expected);
            if pat == Assent {
                assert_eq!(view.state.versions[1].effective_at, Some(clock((850, 425))));
            }
            cases.push(json!({"vote": pat, "receipt_order": order, "after_two": after_two, "after_three": outcomes(&view)}));
        });
    }
    assert_eq!(cases.len(), 18);
    if let Some(evidence) = assessment() {
        let reference = evidence["all_three_party_receipt_orders"]
            .as_array()
            .unwrap();
        assert_eq!(reference.len(), cases.len());
        for case in &cases {
            assert!(reference.contains(case), "{case}");
        }
    }
    println!(
        "{} receipt orders, Pat assent, defer, decline, two and three replies checked",
        cases.len()
    );
}

fn pinned(path: &Path, digest: &str) -> Vec<u8> {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{} {e}", path.display()));
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        digest,
        "{}",
        path.display()
    );
    bytes
}

fn assessment() -> Option<&'static Value> {
    static DATA: OnceLock<Value> = OnceLock::new();
    let root = env::var_os("EMO_T04P_ARCHIVE_ROOT")?;
    Some(DATA.get_or_init(|| {
        serde_json::from_slice(&pinned(
            &Path::new(&root).join("commitment-design-assessment/evidence.json"),
            "87b2c4b86a10be37238a93dfde88fedca0b668a2a17f04fa8de0ea259287d153",
        ))
        .unwrap()
    }))
}

fn cold_replay(path: &Path, expected: &View, explicit_clock: bool) {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_commitments"));
    cli.arg("replay")
        .arg(path)
        .arg(expected.read_revision.to_string());
    if explicit_clock {
        cli.arg(expected.clock.world_ms.to_string())
            .arg(expected.clock.ai_ms.to_string());
    }
    let out = cli.output().unwrap();
    assert!(
        out.status.success(),
        "{cli:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        serde_json::to_value(expected).unwrap(),
        "{cli:?}"
    );
}

// Restore a prefix constructed directly from the source, without the library's serializer.
fn truncated(source: &Value, end: usize) -> Journal {
    let mut raw = source.clone();
    raw["receipts"].as_array_mut().unwrap().truncate(end);
    Journal::restore(&serde_json::to_vec(&raw).unwrap()).unwrap()
}

fn archive(path: &Path, bytes: &[u8], reference: Option<&Value>) -> (usize, usize) {
    let source: Value = serde_json::from_slice(bytes).unwrap();
    let rows: Vec<Receipt> = serde_json::from_value(source["receipts"].clone()).unwrap();
    let journal = Journal::restore(bytes).unwrap();
    assert_eq!(journal.receipts(), rows);
    let saved = journal.save().unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap(), source);
    let restored = Journal::restore(&saved).unwrap();
    let head = journal.at_revision(journal.head()).unwrap();
    let mut prefixes = 0;
    let mut decisions = vec![];
    for end in 0..=rows.len() {
        let revision = end as u64;
        let cut = truncated(&source, end);
        assert_eq!(cut.head(), revision);
        let view = journal.at_revision(revision).unwrap();
        assert_eq!(view.read_revision, revision);
        assert_eq!(
            view.clock,
            rows[..end].last().map_or(Clock::default(), |r| r.received)
        );
        assert_eq!(view, cut.at_revision(revision).unwrap());
        assert_eq!(view, restored.at_revision(revision).unwrap());
        assert_eq!(
            view,
            Journal::restore(&cut.save().unwrap())
                .unwrap()
                .at_revision(revision)
                .unwrap()
        );
        cold_replay(path, &view, false);
        check(&rows[..end], &view);
        if let Some(case) = reference
            && end + 1 >= rows.len()
        {
            let key = if end == rows.len() {
                "head"
            } else {
                "penultimate"
            };
            assert_eq!(outcomes(&view), case[key], "{} {key}", path.display());
        }
        prefixes += 1;
    }
    for row in &rows {
        let Action::Decide {
            read_revision,
            terms_revision,
            selected_action,
            candidates,
        } = &row.event.action
        else {
            continue;
        };
        let end = *read_revision as usize;
        let read_at = row.event.occurred;
        let read = journal.view(*read_revision, read_at).unwrap();
        assert_eq!(read.clock, read_at);
        assert_eq!(read.read_revision, *read_revision);
        assert_eq!(
            read,
            truncated(&source, end)
                .view(*read_revision, read_at)
                .unwrap()
        );
        assert_eq!(read, restored.view(*read_revision, read_at).unwrap());
        cold_replay(path, &read, true);
        check(&rows[..end], &read);
        assert_eq!(read.current_terms_revision, Some(*terms_revision));
        let d = &head.state.decisions[decisions.len()];
        let Action::Offer { offer } = &rows[0].event.action else {
            panic!()
        };
        let evidence: Vec<_> = rows[..end]
            .iter()
            .map(|r| r.event.event_id.clone())
            .collect();
        assert_eq!(d.read_event_ids, evidence);
        assert_eq!(d.trace, Mark::from(row));
        assert_eq!(d.read_revision, *read_revision);
        assert_eq!(d.terms_revision, *terms_revision);
        assert_eq!(d.terms_event, rows[0].event.event_id);
        assert_eq!(d.terms, offer.terms);
        assert_eq!(d.selected_action, *selected_action);
        assert_eq!(d.candidates, *candidates);
        assert_eq!(
            d,
            &journal.at_revision(row.revision).unwrap().state.decisions[decisions.len()]
        );
        decisions.push([*read_revision, *terms_revision]);
    }
    assert_eq!(head.state.decisions.len(), decisions.len());
    if let Some(case) = reference {
        assert_eq!(json!(decisions), case["decision_reads"]);
    }
    println!(
        "{} prefixes={prefixes} decisions={} head={}",
        path.file_stem().unwrap().to_string_lossy(),
        decisions.len(),
        outcomes(&head)
    );
    (prefixes, decisions.len())
}

#[test]
fn cold_cli_truncated_originals_saved_prefixes_and_decision_reads() {
    let local = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pre-change-late-observation.json");
    assert_eq!(archive(&local, &fs::read(&local).unwrap(), None), (9, 1));

    let Some(root) = env::var_os("EMO_T04P_ARCHIVE_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    let manifest: Value = serde_json::from_slice(&pinned(
        &root.join("commitment-order-design/evidence.json"),
        "6b2309cef56ca16be75489470ca2c305e579e30d84f835c62d5b84fb76bf1587",
    ))
    .unwrap();
    let originals = manifest["original_inputs"].as_object().unwrap();
    let cases = assessment().unwrap()["independent_archives"]
        .as_array()
        .unwrap();
    assert_eq!(cases.len(), 21);
    assert_eq!(originals.len(), 21);
    let mut counts = [0; 4];
    let mut prefixes = 0;
    let mut decisions = 0;
    for (relative, digest) in originals {
        let round = [
            "tester/T04p/cases/",
            "reviewer-T04p-r2/",
            "reviewer-T04p-r3/",
            "tester/T04p/r4/",
        ]
        .iter()
        .position(|dir| relative.starts_with(dir))
        .unwrap();
        let path = root.join(relative);
        let bytes = pinned(&path, digest.as_str().unwrap());
        let case = cases.iter().find(|c| c["sha256"] == *digest).unwrap();
        assert_eq!(case["name"], path.file_stem().unwrap().to_str().unwrap());
        let (p, d) = archive(&path, &bytes, Some(case));
        counts[round] += 1;
        prefixes += p;
        decisions += d;
    }
    assert_eq!(counts, [2, 6, 4, 9]);
    assert_eq!((prefixes, decisions), (171, 12));
    println!(
        "Both manifests and 21 SHA-256 originals R1–R4 {counts:?}, {prefixes} prefixes and {decisions} decisions verified by cold CLI, raw truncation and save/restore"
    );
}
