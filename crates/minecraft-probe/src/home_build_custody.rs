//! Operator evidence. An ordinary player receives only the committed placement bytes.
use super::*;
use postgres::{Client, NoTls};
use std::os::unix::fs::MetadataExt;
/// The player's packet trace uses Linux CLOCK_MONOTONIC. PostgreSQL timestamps use UTC.
pub(crate) fn stamp() -> Result<Value> {
    let mut mono = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // The kernel initializes this local timespec on a successful clock_gettime.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut mono) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(
        json!({"mono_ns":mono.tv_sec * 1_000_000_000 + mono.tv_nsec,"unix_us":u64::try_from(utc.as_micros())?}),
    )
}

pub(crate) const PROFILE: &str = "g03.dispatch.v1";
pub(crate) fn connect() -> Result<Client> {
    Ok(Client::connect(&std::env::var("EMO_DATABASE_URL")?, NoTls)?)
}

pub(crate) fn process(pid: u32) -> Result<Value> {
    let path = std::path::PathBuf::from(format!("/proc/{pid}"));
    let stat = std::fs::read_to_string(path.join("stat"))?;
    let start = stat
        .rsplit_once(')')
        .and_then(|(_, s)| s.split_whitespace().nth(19))
        .ok_or_else(|| eyre!("missing actuator process start"))?;
    Ok(
        json!({"pid":pid,"start":start,"uid":std::fs::metadata(&path)?.uid(),
        "host":std::fs::read_to_string("/etc/machine-id")?.trim(),
        "boot":std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        "namespace":std::fs::read_link(path.join("ns/pid"))?.to_string_lossy()}),
    )
}
fn session(v: &Value) -> Result<(i32, i64)> {
    let (pid, ns) = identity_ns(v)?;
    Ok((pid, ns / 1000))
}
pub(crate) fn identity_ns(v: &Value) -> Result<(i32, i64)> {
    let mut parts = v
        .as_str()
        .ok_or_else(|| eyre!("missing player session"))?
        .split('.');
    ensure!(parts.next() == Some("azalea"), "invalid player session");
    let pid = parts.next().unwrap_or("").parse::<i32>()?;
    let ns = parts.next().unwrap_or("").parse::<i64>()?;
    ensure!(
        pid > 0 && ns > 0 && parts.next().is_none(),
        "invalid ordinary session identity"
    );
    Ok((pid, ns))
}
pub(super) fn source(
    db: &mut Client,
    scope: Scope,
    f: &persistence::Frame,
    record: &str,
    v: &Value,
    world: &Value,
) -> Result<()> {
    let row = db.query_one("SELECT j.world_id,j.world_epoch,j.world_boot_id,j.source_id,j.source_boot_id,j.source_seq,a.position,a.revision,
        (extract(epoch from j.received_at)*1000000)::bigint FROM emo_store.input_journal j
        JOIN emo_store.applied_inputs a USING(agent_id,branch_id,record_id)
        WHERE j.agent_id=$1 AND j.branch_id=$2 AND j.record_id=$3", &[&scope.agent_id,&scope.branch_id,&record])?;
    let cursor = v["frame"]["client_packet_seq"]
        .as_i64()
        .or_else(|| v["packet"].as_i64())
        .ok_or_else(|| eyre!("missing original observation cursor"))?;
    ensure!(
        v["actor"] == scope.agent_id
            && v["scope"] == scope.branch_id
            && v["world"] == *world
            && row.get::<_, String>(0) == scope.branch_id
            && row.get::<_, i64>(1) == 1
            && *world == row.get::<_, String>(2)
            && row.get::<_, String>(3) == scope.agent_id
            && v["session"] == row.get::<_, String>(4)
            && row.get::<_, i64>(5) == cursor
            && row.get::<_, i32>(6) == 0
            && row.get::<_, i64>(7) == f.revision
            && session(&v["session"])?.1 <= row.get::<_, i64>(8),
        "first-person journal lineage differs for {record}"
    );
    Ok(())
}
pub(crate) fn claim_us(db: &mut Client, scope: Scope, id: &str) -> Result<i64> {
    Ok(db
        .query_one(
            "SELECT (extract(epoch from claimed_at)*1000000)::bigint FROM emo_store.dispatch_claims
        WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3",
            &[&scope.agent_id, &scope.branch_id, &id],
        )?
        .get(0))
}
pub(crate) fn ticket(db: &mut Client, scope: Scope, id: &str) -> Result<i64> {
    Ok(db.query_one("SELECT ticket FROM emo_store.dispatch_admissions WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3 AND closed_by='gateway_boundary'", &[&scope.agent_id,&scope.branch_id,&id])?.get(0))
}
/// The common game host processed the three ordinary placements sequentially, across two writers.
pub(super) fn continuity(db: &mut Client, branch: &str, midpoint: bool) -> Result<()> {
    let rows=db.query("SELECT a.message_id,a.ticket,a.process_start,a.actuator_host,a.actuator_boot,a.pid_namespace,a.actuator_uid,
         c.claimed_at >= lag(r.recorded_at) OVER(ORDER BY a.ticket)
         FROM emo_store.dispatch_admissions a JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
         JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
         WHERE a.branch_id=$1 AND a.agent_id IN ('HomePartner','HomeResident') ORDER BY a.ticket",&[&branch])?;
    let expected = ["fit.left", "fit.middle", "fit.right"];
    ensure!(
        rows.len() == if midpoint { 2 } else { 3 },
        "missing original shared-work authority"
    );
    let mut previous = 0u64;
    let mut prior_ticket = 0;
    let mut domain = None;
    for (i, row) in rows.into_iter().enumerate() {
        let start = row.get::<_, String>(2).parse::<u64>()?;
        let here = (
            row.get::<_, String>(3),
            row.get::<_, String>(4),
            row.get::<_, String>(5),
            row.get::<_, i64>(6),
        );
        ensure!(
            row.get::<_, String>(0) == expected[i]
                && row.get::<_, i64>(1) > prior_ticket
                && start > previous
                && !here.0.is_empty()
                && !here.1.is_empty()
                && !here.2.is_empty()
                && here.3 >= 0
                && domain.as_ref().is_none_or(|d| d == &here)
                && (i == 0 || row.get::<_, Option<bool>>(7) == Some(true)),
            "different actuator lifetime or admission order"
        );
        previous = start;
        prior_ticket = row.get::<_, i64>(1);
        domain = Some(here);
    }
    Ok(())
}
pub(crate) fn historical_physical(
    db: &mut Client,
    scope: Scope,
    id: &str,
    server: &Value,
    after: &Value,
) -> Result<()> {
    let row=db.query_one("SELECT a.actuator_boot,(extract(epoch from r.recorded_at)*1000000)::bigint
        FROM emo_store.dispatch_admissions a JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
        WHERE a.agent_id=$1 AND a.branch_id=$2 AND a.message_id=$3",&[&scope.agent_id,&scope.branch_id,&id])?;
    ensure!(
        server["boot"] == row.get::<_, String>(0) && row.get::<_, i64>(1) <= session(after)?.1,
        "actuator boot or reconciliation outside the original physical session"
    );
    Ok(())
}
pub(crate) fn confirmed_us(db: &mut Client, scope: Scope, id: &str) -> Result<i64> {
    Ok(db.query_one("SELECT (extract(epoch from recorded_at)*1000000)::bigint FROM emo_store.dispatch_receipts
        WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3",&[&scope.agent_id,&scope.branch_id,&id])?.get(0))
}
fn us(stamp: &Value) -> Result<i64> {
    stamp["unix_us"]
        .as_i64()
        .filter(|n| *n > 0)
        .ok_or_else(|| eyre!("missing controller UTC clock"))
}
fn ns(stamp: &Value) -> Result<i64> {
    stamp["mono_ns"]
        .as_i64()
        .filter(|n| *n > 0)
        .ok_or_else(|| eyre!("missing controller monotonic clock"))
}
/// Check the original database clock values and admission against both ends of this exact action.
pub(super) fn operation(
    db: &mut Client,
    scope: Scope,
    frame: &persistence::Frame,
    old: &Value,
    state: &Value,
    fresh: &Value,
) -> Result<Value> {
    let intent = &old["pending"];
    let id = intent["id"]
        .as_str()
        .ok_or_else(|| eyre!("missing original placement"))?;
    let origin = format!("origin.{id}");
    let row=db.query_opt("SELECT o.payload,o.revision,c.claimed_epoch,(extract(epoch from c.claimed_at)*1000000)::bigint,
        a.actuator_pid,a.actuator_boot,a.actuator_host,a.pid_namespace,a.actuator_uid,a.process_start,a.closed_by,
        r.confirmed_epoch,(extract(epoch from r.recorded_at)*1000000)::bigint,r.evidence,
        (extract(epoch from j.received_at)*1000000)::bigint,(extract(epoch from k.received_at)*1000000)::bigint,
        a.ticket,l.message_id IS NULL
        FROM emo_store.outbound_messages o JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
        JOIN emo_store.dispatch_admissions a USING(agent_id,branch_id,message_id)
        JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
        LEFT JOIN emo_store.legacy_dispatch_claims l USING(agent_id,branch_id,message_id)
        JOIN emo_store.input_journal j ON (j.agent_id,j.branch_id,j.record_id)=(o.agent_id,o.branch_id,$4)
        JOIN emo_store.input_journal k ON (k.agent_id,k.branch_id,k.record_id)=(o.agent_id,o.branch_id,$5)
        WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",&[&scope.agent_id,&scope.branch_id,&id,&origin,&frame.commit_id])?
        .ok_or_else(||eyre!("unknown/missing operation admission or receipt for {id}"))?;
    let claimed: i64 = row.get(3);
    let confirmed: i64 = row.get(12);
    let process = json!({"pid":row.get::<_,i32>(4),"boot":row.get::<_,String>(5),"host":row.get::<_,String>(6),
        "namespace":row.get::<_,String>(7),"uid":row.get::<_,i64>(8),"start":row.get::<_,String>(9)});
    let (pid, start) = session(&intent["session"])?;
    let (_, relogin) = session(&fresh["session"])?;
    let observation = json!({"id":id,"fresh_source":frame.commit_id,"goal_state_observed":true,"unique_causal_attribution":null});
    let evidence: Value = serde_json::from_slice(row.get(13))?;
    ensure!(
        row.get::<_, &[u8]>(0) == serde_json::to_vec(intent)?
            && row.get::<_, i64>(1) == frame.revision - 1
            && intent["writer_epoch"] == frame.writer_epoch
            && row.get::<_, i64>(2) == frame.writer_epoch
            && row.get::<_, i64>(11) == frame.writer_epoch
            && row.get::<_, bool>(17)
            && row.get::<_, i64>(16) > 0
            && process["pid"] == pid
            && process["start"]
                .as_str()
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|n| n > 0)
            && row.get::<_, Option<String>>(10).as_deref() == Some("gateway_boundary")
            && start <= row.get::<_, i64>(14)
            && row.get::<_, i64>(14) <= claimed
            && claimed <= relogin
            && relogin <= row.get::<_, i64>(15)
            && row.get::<_, i64>(15) <= confirmed
            && state["last_reconciled"] == observation,
        "original placement bytes, admission, writer or time order differs for {id}"
    );
    if state["format"] != "g03.home.v4" {
        ensure!(evidence == observation, "unbound historical effect receipt");
        return Ok(Value::Null);
    }
    let c = &evidence["claim"];
    let before = &c["before"];
    let after = &c["after"];
    let confirm = &evidence["confirm_before"];
    let ack = &state["local_submission"];
    ensure!(
        evidence["observation"] == observation
            && c["profile"] == PROFILE
            && c["id"] == id
            && c["scope"] == scope.branch_id
            && c["actor"] == scope.agent_id
            && c["revision"] == frame.revision - 1
            && c["writer_epoch"] == frame.writer_epoch
            && c["session"] == intent["session"]
            && c["process"] == process
            && c["ticket"] == row.get::<_, i64>(16)
            && c["claimed_us"] == claimed
            && c["sha256"] == digest_hex(&serde_json::to_vec(intent)?)
            && row.get::<_, i64>(14) <= us(before)?
            && us(before)? <= claimed
            && claimed <= us(after)?
            && us(after)? <= relogin
            && row.get::<_, i64>(15) <= us(confirm)?
            && us(confirm)? <= confirmed
            && ns(before)? <= ns(after)?
            && ns(after)? / 1_000_000
                <= ack["stamp_ms"]
                    .as_i64()
                    .ok_or_else(|| eyre!("enqueue clock"))?
            && ns(after)? / 1_000_000
                <= ack["outgoing"]["sent_ms"]
                    .as_i64()
                    .ok_or_else(|| eyre!("packet clock"))?
            && ack["outgoing"]["sent_ms"].as_i64() <= Some(ns(confirm)? / 1_000_000),
        "measured claim/actuator differs from the independent controller capture: {id}"
    );
    Ok(json!({"evidence":evidence,"recorded_us":confirmed}))
}
pub(crate) fn digest_hex(bytes: &[u8]) -> String {
    persistence::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
pub(crate) fn sealed(captured: &Value, durable: &Value, server: &Value) -> Result<()> {
    let before = &durable["evidence"]["confirm_before"];
    let after = &captured["confirm_after"];
    let recorded = durable["recorded_us"]
        .as_i64()
        .ok_or_else(|| eyre!("missing actual receipt time"))?;
    ensure!(
        captured["evidence"] == durable["evidence"]
            && captured["recorded_us"] == recorded
            && durable["evidence"]["claim"]["process"]["boot"] == server["boot"]
            && us(before)? <= recorded
            && recorded <= us(after)?
            && ns(before)? <= ns(after)?,
        "physical custody or confirmation bounds differ"
    );
    Ok(())
}

/// Each ms sample denotes an interval. Keep the earliest feasible instant,
/// including the ns part of every earlier bound, through intervening ms samples.
/// No fixed mapping to wall time. All producers ran on this one boot.
#[derive(Default, Clone, Copy)]
struct Mono(i64);
impl Mono {
    fn exact(&mut self, stamp: &Value) -> Result<()> {
        let next = ns(stamp)?;
        ensure!(self.0 <= next, "reversed controller monotonic time");
        self.0 = next;
        Ok(())
    }

    fn millis(&mut self, ms: i64) -> Result<()> {
        ensure!(
            self.0 / 1_000_000 <= ms,
            "reversed local observation or sender stamp"
        );
        self.0 = self.0.max(
            ms.checked_mul(1_000_000)
                .ok_or_else(|| eyre!("monotonic clock overflow"))?,
        );
        Ok(())
    }
}

fn millis(v: &Value) -> Result<i64> {
    v.as_i64()
        .filter(|n| *n >= 0)
        .ok_or_else(|| eyre!("missing local observation clock"))
}

fn login_ms(input: &Value) -> Result<i64> {
    millis(&input["motion"]["login"][0]["received_ms"])
}

/// The two stamps fork after enqueue. The watcher observes the placement
/// after the packet, but need not wait for the enqueue call to return.
pub(super) struct Scene {
    login: Option<i64>,
    sample: i64,
    expiry: Option<i64>,
    outgoing: Option<(i64, i64)>,
}
impl Scene {
    pub(super) fn capture(id: &str, input: &Value, state: &Value) -> Result<Self> {
        let watched = id == "joint.watched";
        let ack = &state["local_submission"];
        Ok(Self {
            login: if watched {
                None
            } else {
                Some(login_ms(input)?)
            },
            sample: millis(&input[if watched { "observed_ms" } else { "stamp_ms" }])?,
            expiry: if id.starts_with("origin.") {
                Some(millis(&state["pending"]["expiry_ms"])?)
            } else {
                None
            },
            outgoing: if matches!(id, "peer.checked" | "midpoint" | "complete") {
                Some((
                    millis(&ack["outgoing"]["sent_ms"])?,
                    millis(&ack["stamp_ms"])?,
                ))
            } else {
                None
            },
        })
    }
}

/// Check all known predecessors of the release before giving bytes to the player.
/// Expiry constrains permission, not the later packet callback or receipt.
pub(crate) fn release(origin: &Value, intent: &Value, ingress: i64, claim: &Value) -> Result<()> {
    let mut mono = Mono::default();
    mono.millis(millis(&origin["stamp_ms"])?)?;
    claim_bounds(&mut mono, millis(&intent["expiry_ms"])?, ingress, claim)?;
    Ok(())
}

fn claim_bounds(mono: &mut Mono, expiry: i64, ingress: i64, claim: &Value) -> Result<()> {
    mono.millis(expiry - 4000)?;
    if !claim.is_null() {
        mono.exact(&claim["before"])?;
        mono.exact(&claim["after"])?;
        let claimed = claim["claimed_us"]
            .as_i64()
            .ok_or_else(|| eyre!("missing claim time"))?;
        ensure!(
            ingress <= us(&claim["before"])?
                && us(&claim["before"])? <= claimed
                && claimed <= us(&claim["after"])?
                && mono.0 / 1_000_000 <= expiry,
            "claim outside original release bounds"
        );
    }
    Ok(())
}

/// Only the physical archive has the independent post-confirmation sample.
pub(crate) fn successor(captured: &Value, next: &Value, next_claim: Option<&Value>) -> Result<()> {
    let after = &captured["confirm_after"];
    ensure!(
        us(after)? <= session(&next["session"])?.1,
        "later login precedes physical confirmation"
    );
    let mut mono = Mono::default();
    mono.exact(after)?;
    mono.millis(login_ms(next)?)?;
    // Intermediate ms observations cannot discard the finer lower bound.
    if let Some(claim) = next_claim {
        mono.exact(&claim["before"])?;
    }
    Ok(())
}

/// The controller completes each ingestion/commit before advancing along this
/// timeline, including when the next player is owned by the other writer.
pub(super) fn journal_order(
    db: &mut Client,
    branch: &str,
    midpoint: bool,
    scenes: &std::collections::BTreeMap<String, Scene>,
    report: &serde_json::Map<String, Value>,
) -> Result<()> {
    const ORDER: &[&str] = &[
        "joint.before",
        "origin.fit.left",
        "joint.watched",
        "peer.checked",
        "origin.fit.middle",
        "midpoint",
        "restart.read",
        "origin.fit.right",
        "complete",
    ];
    let ids = if midpoint { &ORDER[..6] } else { ORDER };
    let rows = db.query("SELECT j.record_id,j.source_boot_id,j.ingest_seq,(extract(epoch from j.received_at)*1000000)::bigint
        FROM emo_store.input_journal j JOIN emo_store.applied_inputs a USING(agent_id,branch_id,record_id)
        WHERE j.branch_id=$1 AND j.agent_id IN ('HomeResident','HomePartner') ORDER BY j.ingest_seq",&[&branch])?;
    ensure!(
        rows.len() == ids.len(),
        "unexpected number of applied home observations"
    );
    let mut mono = Mono::default();
    let mut lower = 0;
    let mut previous_session = 0;
    let mut names = std::collections::BTreeSet::new();
    let mut enqueue_return = Mono::default();
    let mut seq = 0;
    for (row, &id) in rows.iter().zip(ids) {
        let ingress = row.get::<_, i64>(3);
        let serial = row.get::<_, i64>(2);
        ensure!(
            row.get::<_, String>(0) == id && serial > seq && lower <= ingress,
            "controller journal order differs at {id}"
        );
        let scene = scenes
            .get(id)
            .ok_or_else(|| eyre!("missing verified scene {id}"))?;
        if let Some(ms) = scene.login {
            // Every new player starts after the preceding child exits.
            // The watch update instead shares its original session.
            mono.0 = mono.0.max(enqueue_return.0);
            mono.millis(ms)?;
            let identity = row.get::<_, String>(1);
            let (_, login_ns) = identity_ns(&json!(identity))?;
            ensure!(
                names.insert(identity)
                    && previous_session <= login_ns
                    && lower <= login_ns / 1000
                    && login_ns / 1000 <= ingress,
                "ordinary login/ingress outside controller order at {id}"
            );
            previous_session = login_ns;
        }
        mono.millis(scene.sample)?;
        lower = ingress;
        seq = serial;
        let (actor, step, confirm) = match id {
            "origin.fit.left" => (PEER, "fit.left", false),
            "peer.checked" => (PEER, "fit.left", true),
            "origin.fit.middle" => (RES, "fit.middle", false),
            "midpoint" => (RES, "fit.middle", true),
            "origin.fit.right" => (RES, "fit.right", false),
            "complete" => (RES, "fit.right", true),
            _ => continue,
        };
        let scope = Scope {
            agent_id: actor,
            branch_id: branch,
        };
        let evidence = &report[actor]["dispatch_custody"][step]["evidence"];
        let barrier = if confirm {
            if !evidence.is_null() {
                mono.exact(&evidence["confirm_before"])?;
            }
            confirmed_us(db, scope, step)?
        } else {
            let claim = &evidence["claim"];
            claim_bounds(
                &mut mono,
                scene.expiry.ok_or_else(|| eyre!("missing intent expiry"))?,
                ingress,
                claim,
            )?;
            let result = match step {
                "fit.left" => "peer.checked",
                "fit.middle" => "midpoint",
                "fit.right" => "complete",
                _ => return Err(eyre!("unknown action")),
            };
            let (packet, enqueue) = scenes
                .get(result)
                .and_then(|s| s.outgoing)
                .ok_or_else(|| eyre!("missing sender clocks for {step}"))?;
            enqueue_return = mono;
            enqueue_return.millis(enqueue)?;
            mono.millis(packet)?;
            if claim.is_null() {
                claim_us(db, scope, step)?
            } else {
                us(&claim["after"])?
            }
        };
        ensure!(lower <= barrier, "action precedes original ingress at {id}");
        lower = barrier;
    }
    Ok(())
}

#[cfg(test)]
mod timing {
    use super::*;

    #[test]
    fn coarse_sample_does_not_erase_an_earlier_fine_bound() {
        let mut cursor = Mono::default();
        cursor.exact(&json!({"mono_ns":4_000_456})).unwrap();
        cursor.millis(4).unwrap();
        assert!(cursor.exact(&json!({"mono_ns":4_000_455})).is_err());
        cursor.exact(&json!({"mono_ns":4_000_456})).unwrap();
        cursor.exact(&json!({"mono_ns":4_999_999})).unwrap();
        assert!(cursor.millis(3).is_err());
        assert!(cursor.millis(i64::MAX).is_err());
        cursor.millis(5).unwrap();
    }

    #[test]
    fn intent_and_claim_precede_release_at_recorded_precision() {
        let mut claim = json!({"before":{"unix_us":100,"mono_ns":12_000_000},"claimed_us":100,
                            "after":{"unix_us":100,"mono_ns":12_001_000}});
        let origin = json!({"stamp_ms":12});
        let intent = json!({"expiry_ms":4012});
        release(&origin, &intent, 100, &claim).unwrap();
        assert!(release(&origin, &intent, 101, &claim).is_err());
        assert!(release(&origin, &json!({"expiry_ms":4011}), 100, &claim).is_err());
        claim["after"]["mono_ns"] = json!(4_012_999_999_i64);
        release(&origin, &intent, 100, &claim).unwrap();
        claim["after"]["mono_ns"] = json!(4_013_000_000_i64);
        assert!(release(&origin, &intent, 100, &claim).is_err());
    }
}
