//! Only the authenticated effect stream can supply an Effect. Audit rows
//! can invalidate it but cannot be converted into one.
use super::*;
use writes::Write;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Effect {
    pub connection: u64,
    pub nonce: String,
    pub generation: u64,
    pub food: [i32; 2],
    pub slot: [i32; 6],
}

#[derive(Deserialize)]
struct Envelope {
    v: u8,
    pid: u32,
    n: u64,
    ms: u64,
    kind: String,
    #[serde(flatten)]
    data: Value,
}

pub(super) struct Candidate {
    pub serial: u64,
    pub original: String,
    pub data: Effect,
}

struct Entry {
    header: Envelope,
    observed: u64,
    effect: Option<Candidate>,
}

fn number(data: &Value, field: &str) -> Result<u64> {
    data[field]
        .as_u64()
        .ok_or_else(|| eyre!("missing observer {field}"))
}

fn stream(w: &World) -> Result<Vec<Entry>> {
    let len = w.messages.len() + w.effects.len();
    ensure!(
        w.observer.is_some_and(|id| id > 0) && (1..=4096).contains(&len),
        "missing observer record"
    );
    let mut all = BTreeMap::new();
    let mut read = |packet: &server::Datagram, last: &mut u64, own: bool| -> Result<()> {
        ensure!(
            packet.sender > 1
                && packet.sender as u32 == w.server.pid
                && packet.uid == w.server.uid
                && packet.body.len() <= 4096,
            "observer issuer"
        );
        let header: Envelope = unique::decode(packet.body.as_bytes())?;
        ensure!(own == (header.kind == "effect"), "measurement channel");
        ensure!(
            header.v == 2 && header.pid == w.server.pid && *last < header.n,
            "observer order"
        );
        *last = header.n;
        let effect = if own {
            Some(Candidate {
                serial: header.n,
                original: sha(packet)?,
                data: serde_json::from_value(header.data.clone()).wrap_err("measurement shape")?,
            })
        } else {
            None
        };
        let observed = packet.observed_ms;
        ensure!(
            all.insert(
                header.n,
                Entry {
                    header,
                    observed,
                    effect
                }
            )
            .is_none(),
            "observer duplicate"
        );
        Ok(())
    };
    let mut last = 0;
    for packet in &w.messages {
        read(packet, &mut last, false)?;
    }
    last = 0;
    for packet in &w.effects {
        read(&packet.raw, &mut last, true)?;
    }
    let mut sent = w.launched_ms;
    let mut seen = sent;
    for (index, entry) in all.values().enumerate() {
        let h = &entry.header;
        ensure!(
            h.n == index as u64 + 1
                && sent <= h.ms
                && h.ms <= entry.observed
                && seen <= entry.observed
                && entry.observed <= w.stopped_ms,
            "observer order"
        );
        sent = h.ms;
        seen = entry.observed;
    }
    Ok(all.into_values().collect())
}

#[derive(Clone, Copy)]
pub(super) struct Point {
    pub order: u64,
    pub observed: u64,
}

pub(super) struct Route {
    pub marker: Point,
    pub active: Point,
    pub branch: Point,
    pub clear: Point,
    pub uid: i32,
    pub generation: u64,
}

#[derive(Default)]
pub(super) struct Session {
    pub connection: u64,
    pub route: Option<Route>,
    pub writes: Vec<Write>,
    pub measurement: Option<Candidate>,
    join: u64,
    leave: u64,
}

fn expected<'a>(events: &mut impl Iterator<Item = &'a Entry>, kind: &str) -> Result<&'a Entry> {
    let e = events
        .next()
        .ok_or_else(|| eyre!("missing observer record"))?;
    ensure!(e.header.kind == kind, "branch order: expected {kind}");
    Ok(e)
}

fn participant(row: &Envelope, peer: &str, a: &Attempt) -> Result<(u64, u64)> {
    let d = &row.data;
    let connection = number(d, "connection")?;
    let o = number(d, "o")?;
    ensure!(
        *d == json!({"connection":connection, "peer":peer,
        "uuid":a.pre.uuid, "entity":a.pre.entity, "o":o}),
        "server identity"
    );
    Ok((connection, o))
}

fn route<'a>(
    rows: &mut impl Iterator<Item = &'a Entry>,
    a: &Attempt,
    peer: &str,
    s: &mut Session,
    generation: u64,
    tick: &mut u64,
) -> Result<()> {
    let interrupted = a.assignment.case == Case::Interrupt;
    let kinds = [
        "marker",
        "use",
        "active",
        if interrupted { "release" } else { "complete" },
        "clear",
    ];
    let mut last_rx = 0;
    let mut last_order = s.join;
    let mut uid = 0;
    let mut points = Vec::new();
    let mut clear_n = 0;
    for (step, kind) in kinds.into_iter().enumerate() {
        let entry = expected(rows, kind)?;
        let row = &entry.header;
        let d = &row.data;
        let o = number(d, "o")?;
        let time = number(d, "tick")?;
        ensure!(o > last_order && time >= *tick, "route order");
        ensure!(kind != "complete" || time > *tick, "completion tick order");
        // These pairs occur in one synchronous callback. World time
        // advances between inbound processing and player ticks.
        ensure!(
            !matches!(kind, "active" | "clear") || time == *tick,
            "callback tick mismatch"
        );
        *tick = time;
        last_order = o;
        ensure!(d["connection"] == s.connection, "connection changed");
        ensure!(
            d["peer"] == peer
                && d["uuid"] == a.pre.uuid
                && d["entity"] == a.pre.entity
                && d["nonce"] == a.assignment.nonce,
            "server identity"
        );
        let mut body = json!({"connection":s.connection,"peer":peer,"uuid":a.pre.uuid,
            "entity":a.pre.entity,"nonce":a.assignment.nonce,"o":o,"tick":time});
        if step >= 2 {
            body["generation"] = json!(generation);
        }
        let release = interrupted && step >= 3;
        // The enqueue/body checks have already fixed both event counts.
        let local = &a.actions[usize::from(release)].events[usize::from(!release && step > 0)];
        ensure!(
            local.stamp_ms <= row.ms && row.ms <= a.end.post.hud.stamp_ms,
            "route occurrence"
        );
        match kind {
            "marker" | "use" | "release" => {
                let rx = number(d, "rx")?;
                ensure!(
                    rx > last_rx && (step != 1 || rx - last_rx == 1),
                    "server receive order"
                );
                ensure!(d["body"] == json!(local.body), "server packet bytes");
                body["rx"] = json!(rx);
                body["body"] = json!(local.body);
                last_rx = rx;
            }
            "active" | "complete" => {
                if step == 2 {
                    uid = serde_json::from_value(d["uid"].clone())?;
                    ensure!(uid != 0, "empty uid");
                }
                let r = &a.actions[0].at;
                let held = r
                    .hud
                    .main
                    .as_ref()
                    .ok_or_else(|| eyre!("missing held item"))?;
                body["hand"] = json!("main");
                body["item"] = json!(held.kind);
                body["count"] = json!(held.count);
                body["default"] = json!(held.vanilla_patch);
                body["slot"] = json!(r.selected);
                body["uid"] = json!(uid);
            }
            _ => clear_n = row.n,
        }
        ensure!(*d == body, "active generation or item");
        points.push(Point {
            order: o,
            observed: entry.observed,
        });
    }
    s.route = Some(Route {
        marker: points[0],
        active: points[2],
        branch: points[3],
        clear: points[4],
        uid,
        generation,
    });
    if !interrupted && a.pre.profile == ACTOR {
        let effect = expected(rows, "effect")?;
        ensure!(
            effect
                .effect
                .as_ref()
                .is_some_and(|candidate| candidate.data.connection == s.connection
                    && candidate.data.nonce == a.assignment.nonce
                    && candidate.data.generation == generation),
            "measurement authority"
        );
        ensure!(
            effect.header.n == clear_n + 1 && effect.header.ms <= a.end.post.hud.stamp_ms,
            "measurement order"
        );
    }
    Ok(())
}

// Occurrence is ordered independently of transmission. In particular write
// rows are buffered outside game locks and flushed later.
pub(super) fn verify(w: &World, peers: &[String]) -> Result<Vec<Session>> {
    let mut all = stream(w)?;
    let end = all
        .pop()
        .ok_or_else(|| eyre!("missing observer end"))?
        .header;
    let count = all.iter().filter(|r| r.header.kind == "write").count();
    ensure!(
        end.kind == "end" && end.ms >= w.stopping_ms && end.data == json!({"writes":count}),
        "observer termination"
    );
    let (live, deferred) = all.split_at(all.len() - count);
    ensure!(
        deferred
            .iter()
            .all(|e| e.header.kind == "write" && e.header.ms >= w.stopping_ms),
        "deferred writer stream"
    );
    let mut rows = live.iter();
    let mut ids = BTreeMap::new();
    let mut sessions = Vec::new();
    let mut generation = 0;
    let mut tick = 0;
    let mut prior_member = 0;
    for (index, (a, peer)) in w.attempts.iter().zip(peers).enumerate() {
        let h = &expected(&mut rows, "join")?.header;
        let (connection, join) = participant(h, peer, a)?;
        ensure!(
            ids.insert(connection, index).is_none(),
            "reused server connection"
        );
        ensure!(
            prior_member < join && (a.before.stamp_ms..=a.pre.hud.stamp_ms).contains(&h.ms),
            "join chronology"
        );
        // add_player records join before spawn_java_player sends CLogin.
        // Replay already verified this connection's first packet is Login.
        ensure!(
            a.end.trace.first().is_some_and(|login| h.ms <= login.ms),
            "login before join"
        );
        prior_member = join;
        let mut session = Session {
            connection,
            join,
            ..Default::default()
        };
        if a.assignment.case.marked() {
            generation += 1;
            route(&mut rows, a, peer, &mut session, generation, &mut tick)?;
        }
        sessions.push(session);
        if a.assignment.case == Case::Wait {
            continue;
        }
        for i in std::iter::once(index).chain(
            index
                .checked_sub(1)
                .filter(|i| w.attempts[*i].assignment.case == Case::Wait),
        ) {
            let h = &expected(&mut rows, "leave")?.header;
            let s = &mut sessions[i];
            let a = &w.attempts[i];
            let (connection, leave) = participant(h, &peers[i], a)?;
            ensure!(
                s.connection == connection
                    && s.route.as_ref().map_or(s.join, |r| r.clear.order) < leave
                    && prior_member < leave
                    && (a.end.post.hud.stamp_ms..=w.stopping_ms).contains(&h.ms),
                "leave chronology"
            );
            s.leave = leave;
            prior_member = leave;
        }
    }
    ensure!(rows.next().is_none(), "extra observer record");
    let mut occurrence = BTreeMap::new();
    let mut mark = |order, ms| -> Result<()> {
        ensure!(
            order > 0 && occurrence.insert(order, ms).is_none(),
            "recorder order"
        );
        Ok(())
    };
    let mut last_finish = 0;
    for entry in all {
        let h = entry.header;
        let d = &h.data;
        let id = number(d, "connection")?;
        let index = *ids
            .get(&id)
            .ok_or_else(|| eyre!("unbound server connection"))?;
        let s = &mut sessions[index];
        if let Some(candidate) = entry.effect {
            let e = &candidate.data;
            let a = &w.attempts[index];
            ensure!(
                a.pre.profile == ACTOR
                    && a.assignment.case == Case::Use
                    && s.route
                        .as_ref()
                        .is_some_and(|r| e.generation == r.generation)
                    && e.nonce == a.assignment.nonce
                    && s.measurement.is_none(),
                "measurement authority"
            );
            s.measurement = Some(candidate);
        } else if h.kind == "write" {
            let write: Write = serde_json::from_value(h.data).wrap_err("write shape")?;
            ensure!(
                s.join < write.begin
                    && write.begin < write.finish
                    && write.finish < s.leave
                    && write.from_ms <= write.to_ms
                    && write.to_ms <= h.ms,
                "writer boundaries"
            );
            ensure!(last_finish < write.finish, "deferred writer order");
            last_finish = write.finish;
            mark(write.begin, write.from_ms)?;
            mark(write.finish, write.to_ms)?;
            s.writes.push(write);
        } else {
            mark(number(d, "o")?, h.ms)?;
        }
    }
    ensure!(occurrence.values().is_sorted(), "recorder chronology");
    Ok(sessions)
}
