use super::*;
use crate::Cli;
use clap::Parser;
use emo_training_model::Forward;
use trace_export::sha;
use worker::{Claim, Exchange, Probe, Ready, Release, Reply};

fn trial() -> Trial {
    Trial {
        agent: "private-test".into(),
        dir: PathBuf::new(),
        ticks: END,
        paced: false,
        plan_sha256: sha(b"test"),
        mode: None,
    }
}

fn exchange(b: Branch<'_>, pid: u32) -> Result<Exchange> {
    let request = worker::request(b, 500);
    let pin = worker::digest(&request)?;
    let release = Release {
        request_sha256: pin.clone(),
        tables_sha256: sha(b"tables"),
        sent_ns: 11,
    };
    let reply = Reply {
        pid,
        request: request.clone(),
        request_sha256: pin.clone(),
        candidate: 501,
        release_sha256: worker::digest(&release)?,
        computed_ns: 4,
        returned_ns: 12,
    };
    Ok(Exchange {
        claim: Claim {
            payload: serde_json::to_vec(&request)?,
            claimed_ns: 1,
        },
        spawned_ns: 2,
        ready: Ready {
            pid,
            request_sha256: pin,
            received_ns: 3,
        },
        stopped: Probe {
            pid,
            unread: 0,
            checked_ns: 7,
        },
        restarted: Probe {
            pid,
            unread: 0,
            checked_ns: 10,
        },
        release,
        reply,
        joined_ns: 13,
    })
}

#[test]
fn fixed_entry_and_worker_protocol_controls() -> Result<()> {
    let argv = ["storage-clock", "prove-recurrence"];
    assert!(matches!(
        Cli::try_parse_from(argv),
        Ok(Cli::ProveRecurrence)
    ));
    for option in ["--ticks", "--url", "--paced", "--resume", "--retry"] {
        assert!(Cli::try_parse_from(argv.into_iter().chain([option, "1"])).is_err());
    }
    assert_eq!(configuration()["ticks"], 602);
    let t = trial();
    let [a, b] = branches(&t);
    let mut protocol = Protocol {
        initial_writer: 2,
        start_ns: 5,
        exited_ns: 6,
        restart_begin_ns: 8,
        restart_end_ns: 9,
        tables_sha256: sha(b"tables"),
        workers: [exchange(a, 4)?, exchange(b, 5)?],
    };
    let mut controls = vec![];
    controls::protocol([a, b], &protocol, &mut controls)?;
    assert_eq!(controls.len(), 8);
    for test in controls {
        println!("{test}");
    }
    protocol.workers[1].stopped.unread = 1;
    assert_eq!(
        protocol.check([a, b]).unwrap_err().to_string(),
        "worker liveness"
    );
    Ok(())
}

// Only the non-learned transitions and row reconstruction. A zero tensor
// fixture supplies storage space. It cannot pass the learned readback check.
#[test]
fn observed_effects_credit_and_recurrence_survive_serialization() -> Result<()> {
    let t = trial();
    let zero = Forward::new(Profile::Full, &Device::flex());
    let mut controls = vec![];
    let branches = branches(&t);
    let replies = [
        exchange(branches[0], 4)?.reply,
        exchange(branches[1], 5)?.reply,
    ];
    let mut states = [None, None];
    let mut parents = [None, None];
    for tick in 0..=END {
        let mut shared = None;
        for (i, scope) in branches.into_iter().enumerate() {
            let prev = states[i].as_ref();
            let input = cycle::observe(scope, tick, prev)?;
            let bytes = input.payload()?;
            if i == 0 {
                shared = bytes.clone();
            } else {
                assert_eq!(shared, bytes);
            }
            let reply = &replies[i];
            let candidate = cycle::build(
                scope,
                prev,
                parents[i].clone(),
                input,
                (tick == 302).then_some(reply),
                |row| {
                    assert_eq!(row.is_some(), tick != 0);
                    zero.save()
                },
            )?;
            let raw = postcard::to_allocvec(&candidate)?;
            let next = readback::decode(&raw)?;
            let ctx = semantics::ContextAt {
                scope,
                t: tick,
                prev,
                parent: parents[i].as_deref(),
                payload: bytes.as_deref(),
                response: Some(reply),
            };
            ctx.check(&next)
                .with_context(|| format!("{} tick {tick}", scope.name))?;
            if i == 1 {
                controls::state(&ctx, &raw, &mut controls)?;
            }
            if tick == 303 {
                assert!(
                    next.update
                        .as_ref()
                        .unwrap()
                        .deliveries
                        .iter()
                        .all(|d| d.duplicate && d.impulse == [0.; 3])
                );
                assert_eq!(next.frame.workspace.episodes.len(), 2);
                assert_eq!(next.frame.core.ledger().record_journal().len(), 2);
                assert_eq!(next.submitted.as_ref().unwrap().0.record_id, "input-2");
            }
            if matches!(tick, 301 | 601) {
                let w = &next.frame.workspace;
                let u = &w.passes.last().unwrap().uses[2];
                let prediction = &w.blobs[&u.output_ref]["next_energy_if_recalled_effect_repeats"];
                assert_eq!(
                    *prediction,
                    if i == 0 {
                        Value::Null
                    } else {
                        json!(if tick == 301 { 502 } else { 503 })
                    }
                );
                println!("{} tick {tick} final prediction {prediction}", scope.name);
            }
            parents[i] = Some(sha(&raw));
            states[i] = Some(next);
        }
        semantics::compare(states[0].as_ref().unwrap(), states[1].as_ref().unwrap())?;
    }
    assert_eq!(controls.len(), 16);
    for control in controls {
        println!("{control}");
    }
    Ok(())
}
