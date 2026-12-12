//! The resident sees a single observation and its own durable history.
//! No world handle, console channel, expected material or scoring data.
use super::*;
use clock::{Life, Transition};
use database::Snapshot;
use persistence::{Commit, Source, Store, Writer};
use projection::{Input, Sample};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    pub id: Identity,
    pub epoch: usize,
    pub dsn: String,
    pub contracts: PathBuf,
    pub contract_sha: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    life: Life,
    writer_epoch: usize,
    embodiment_epoch: usize,
    revision: usize,
    current: Value,
    memories: Vec<Value>,
    gap: Option<Value>,
    cursors: Vec<Value>,
    // The binding accompanies its exact raw row. Only the read is an observation.
    binding: Binding,
    open_actions: Vec<String>,
    mode: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Binding {
    child: Process,
    started: Stamp,
    received: Stamp,
    read_sha: String,
}
impl State {
    fn cycle_after_observation(&self) -> Result<State> {
        let mut next = self.clone();
        next.revision += 1;
        ensure!(self.open_actions.is_empty(), "unresolved action");
        next.life.apply(if self.revision == 1 {
            Transition::Pause
        } else {
            Transition::Cycle
        })?;
        Ok(next)
    }
    fn restore(store: &mut Store, id: &Identity, dsn: &str) -> Result<Self> {
        let scope = id.scope();
        let saved = store
            .frame(scope, None)?
            .ok_or_else(|| eyre!("no durable pause"))?;
        ensure!(
            saved.revision == 2
                && saved.writer_epoch == 1
                && saved.inputs.is_empty()
                && saved.message_ids.is_empty(),
            "not a quiescent r2"
        );
        let state: Self = serde_json::from_slice(&saved.state)?;
        let b = &state.binding;
        let read = String::from_utf8(
            store
                .input(scope, "raw.1")?
                .ok_or_else(|| eyre!("missing raw"))?,
        )?;
        let sample = Sample {
            child: b.child.clone(),
            started: b.started,
            received: b.received,
            read,
        };
        let snap = Snapshot::read(dsn)?;
        verify_rows(id, &snap, &[sample])?;
        ensure!(
            state.life.lifecycle == "paused"
                && state.open_actions.is_empty()
                && state.life.ledger.state().weight_update_count == 0,
            "invalid pause"
        );
        Ok(state)
    }
}

fn build(id: &Identity, sample: &Sample, before: Option<&State>) -> Result<(Vec<Input>, State)> {
    let epoch = if before.is_some() { 2 } else { 1 };
    let mut life = if let Some(old) = before {
        old.life.clone()
    } else {
        Life::new(
            value_formation::ledger::Scope {
                instance: ACTOR.into(),
                branch: id.branch.clone(),
            },
            Default::default(),
        )?
    };
    if before.is_none() {
        life.apply(Transition::Cycle)?;
    }
    let inputs = sample.project(id, epoch, before.map(|s| &s.current), life.core_step)?;
    let mut cursors = before.map_or_else(Vec::new, |s| s.cursors.clone());
    let mut gap = None;
    let mut inventory = None;
    let mut memories = before.map_or_else(Vec::new, |s| s.memories.clone());
    let mut current = None;
    for (offset, input) in inputs.iter().enumerate() {
        let row = input.value()?;
        cursors.push(json!({"id":input.id,"source":input.source,"sha256":sha(&input.payload),"ingest_seq":cursors.len()+1}));
        match input.schema() {
            Some("ObservationGap") => {
                let prior = before.ok_or_else(|| eyre!("gap without pause"))?;
                ensure!(
                    offset == 0
                        && row["last_observed_clock"] == prior.current["clock"]
                        && row["last_confirmed_source"] == prior.current["source"]
                        && row["reason"] == "planned_pause"
                        && row["unobserved_events_imported_as_experience"] == false,
                    "stale gap"
                );
                gap = Some(row);
            }
            Some("InventorySnapshot") => inventory = Some(row),
            Some("PerceptionFrame") => {
                let inv = inventory
                    .as_ref()
                    .ok_or_else(|| eyre!("no inventory evidence"))?;
                ensure!(
                    inv["inventory"] == row["own_inventory"]
                        && inv["clock"] == row["clock"]
                        && inv["source"]["source_boot_id"] == row["source"]["source_boot_id"]
                        && row["sensor_sequence"] == row["source"]["source_seq"],
                    "split observation"
                );
                if let Some(g) = &gap {
                    ensure!(
                        g["first_available_source"] == row["source"]
                            && g["clock"] == row["clock"]
                            && g["identity"] == row["identity"],
                        "gap endpoint mismatch"
                    );
                    life.apply(Transition::Resume)?;
                }
                memories.push(json!({"revision":2*epoch-1,"observed":row["visible_cells"],"record":row["record_id"],"sha256":sha(&input.payload),"clock":row["clock"]}));
                current = Some(row);
            }
            None => ensure!(input.payload == sample.read, "substituted raw"),
            _ => bail!("unknown projection"),
        }
    }
    ensure!(
        life.lifecycle == "running" && memories.len() == epoch,
        "resume withheld"
    );
    let state = State {
        life,
        writer_epoch: epoch,
        embodiment_epoch: epoch,
        revision: 2 * epoch - 1,
        current: current.ok_or_else(|| eyre!("no current frame"))?,
        memories,
        gap,
        cursors,
        binding: Binding {
            child: sample.child.clone(),
            started: sample.started,
            received: sample.received,
            read_sha: sha(&sample.read),
        },
        open_actions: vec![],
        mode: "REFERENCE_ONLY".into(),
    };
    Ok((inputs, state))
}
pub(super) fn verify_rows(
    id: &Identity,
    snap: &Snapshot,
    samples: &[Sample],
) -> Result<Vec<Input>> {
    let count = samples.len();
    ensure!(
        (1..=2).contains(&count)
            && snap.head
                == json!({"agent_id":ACTOR,"branch_id":id.branch,"writer_epoch":count,"state_revision":count*2,"latest_frame":count*2}),
        "wrong writer or head"
    );
    let mut expected = vec![];
    let mut applied = vec![];
    let mut rows = vec![];
    let mut last = None;
    let mut prior = 0;
    for sample in samples {
        let (inputs, state) = build(id, sample, last.as_ref())?;
        for (position, input) in inputs.iter().enumerate() {
            let actual = snap
                .journal
                .get(rows.len())
                .ok_or_else(|| eyre!("missing journal row"))?;
            let utc = actual["utc_us"]
                .as_i64()
                .ok_or_else(|| eyre!("missing ingest time"))?;
            ensure!(
                utc >= sample.received.utc_us
                    && utc >= prior
                    && *actual == database::row(id, input, rows.len() + 1, utc),
                "journal lineage or byte mismatch at {}",
                input.id
            );
            prior = utc;
            applied.push(json!({"agent_id":ACTOR,"branch_id":id.branch,"record_id":input.id,"revision":state.revision,"position":position}));
            rows.push(input.clone());
        }
        let next = state.cycle_after_observation()?;
        for s in [&state, &next] {
            let bytes = canonical(s)?;
            expected.push(json!({"agent_id":ACTOR,"branch_id":id.branch,"revision":s.revision,"writer_epoch":s.writer_epoch,"commit_id":format!("r{}",s.revision),"state":bytes,"sha":sha(&bytes)}));
        }
        last = Some(next);
    }
    ensure!(
        snap.journal.len() == rows.len() && snap.applied == applied,
        "missing, extra or reordered inputs"
    );
    ensure!(snap.frames == expected, "state, memory or credit drift");
    if count == 1 {
        ensure!(snap.quarantined.is_empty(), "conflict before pause");
    } else {
        ensure!(
            snap.quarantined.len() == 1,
            "missing changed-source quarantine"
        );
        let q = &snap.quarantined[0];
        let utc = q["utc_us"]
            .as_i64()
            .ok_or_else(|| eyre!("missing quarantine time"))?;
        let mut changed = database::row(id, &database::conflict(&rows[3]), 4, utc);
        changed.as_object_mut().unwrap().remove("ingest_seq");
        changed["quarantine_id"] = json!(1);
        ensure!(utc >= prior && *q == changed, "different conflict control");
    }
    Ok(rows)
}

fn source<'a>(id: &'a Identity, row: &'a Input) -> Result<Source<'a>> {
    Ok(Source {
        world_id: &id.world,
        world_epoch: 1,
        world_boot_id: &id.boot,
        source_id: string(&row.source["source_id"])?,
        source_boot_id: string(&row.source["source_boot_id"])?,
        source_seq: 1,
    })
}
fn commit(
    store: &mut Store,
    writer: Writer,
    state: &State,
    rows: &[Input],
    replay: bool,
) -> Result<()> {
    let bytes = canonical(state)?;
    let revision = state.revision as i64;
    let key = format!("r{revision}");
    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    if let Some(existing) = store.committed_revision(writer.scope, &key)? {
        let old = store
            .frame(writer.scope, Some(existing))?
            .ok_or_else(|| eyre!("unknown committed revision"))?;
        ensure!(
            replay
                && existing == revision
                && old.writer_epoch == writer.epoch
                && old.inputs == ids
                && old.state == bytes.as_bytes()
                && old.message_ids.is_empty(),
            "inconsistent recovered ACK"
        );
        return Ok(());
    }
    ensure!(
        !replay
            && store.commit(
                writer,
                Commit {
                    id: &key,
                    expected_revision: revision - 1,
                    state: bytes.as_bytes(),
                    digest: persistence::digest(bytes.as_bytes()),
                    inputs: &ids,
                    messages: &[]
                }
            )? == revision,
        "unexpected commit result"
    );
    Ok(())
}
fn receive<T: DeserializeOwned>() -> Result<T> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}
fn emit(v: Value) -> Result<()> {
    println!("{v}");
    std::io::stdout().flush()?;
    Ok(())
}
pub(super) fn serve() -> Result<()> {
    let start: Start = receive()?;
    let id = &start.id;
    id.validate()?;
    let socket = start
        .dsn
        .strip_prefix("host=/tmp/c12-")
        .and_then(|s| s.strip_suffix(" user=resident port=5432 dbname=postgres connect_timeout=2"))
        .ok_or_else(|| eyre!("not a private socket"))?;
    ensure!(
        socket.len() == 32 && socket.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid private socket name"
    );
    let mut store = Store::connect(&start.dsn)?;
    let before = match start.epoch {
        1 => {
            store.init()?;
            None
        }
        2 => Some(State::restore(&mut store, id, &start.dsn)?),
        _ => bail!("invalid startup"),
    };
    let writer = store.acquire(id.scope())?;
    ensure!(
        writer.epoch == start.epoch as i64,
        "unexpected writer generation"
    );
    emit(
        json!({"ready":writer.epoch,"run":id.runs[start.epoch-1],"restored":before.as_ref().map(|s|s.revision)}),
    )?;
    let sample: Sample = receive()?;
    let cycle_start = now()?;
    if before.is_none() {
        sleep(Duration::from_millis(100));
    }
    let (rows, state) = build(id, &sample, before.as_ref())?;
    for row in &rows {
        let path = Path::new(&row.id);
        save(path, &row.payload)?;
        if row.schema().is_some() {
            ensure!(
                digest(&start.contracts)? == start.contract_sha,
                "validator changed"
            );
            row.validate(&start.contracts, path)?;
        }
    }
    let mut acks = vec![];
    for (i, r) in rows.iter().enumerate() {
        let ack = store.ingest(writer, &r.id, source(id, r)?, r.payload.as_bytes())?;
        ensure!(
            !ack.duplicate
                && ack.sequence == (if before.is_none() { 1 } else { 4 }) + i as i64
                && store.input(writer.scope, &r.id)?.as_deref() == Some(r.payload.as_bytes()),
            "wrong ingest ACK"
        );
        acks.push(ack.sequence);
    }
    commit(&mut store, writer, &state, &rows, false)?;
    let first = now()?;
    let mut controls = Value::Null;
    if before.is_some() {
        for (r, seq) in rows.iter().zip(&acks) {
            let ack = store.ingest(writer, &r.id, source(id, r)?, r.payload.as_bytes())?;
            ensure!(
                ack.duplicate && *seq == ack.sequence,
                "repeated input had an effect"
            );
        }
        commit(&mut store, writer, &state, &rows, true)?;
        let stale = Writer {
            scope: writer.scope,
            epoch: 1,
        };
        ensure!(
            matches!(
                store.commit(
                    stale,
                    Commit {
                        id: "stale",
                        expected_revision: 3,
                        state: b"stale",
                        digest: persistence::digest(b"stale"),
                        inputs: &[],
                        messages: &[]
                    }
                ),
                Err(persistence::Error::Fenced)
            ),
            "old writer accepted"
        );
        let repeated = store
            .frame(writer.scope, None)?
            .ok_or_else(|| eyre!("missing recovery result"))?;
        ensure!(
            repeated.revision == 3 && repeated.state == canonical(&state)?.as_bytes(),
            "duplicate recovery changed result"
        );
        let changed = database::conflict(&rows[0]);
        ensure!(
            matches!(
                store.ingest(
                    writer,
                    &changed.id,
                    source(id, &changed)?,
                    changed.payload.as_bytes()
                ),
                Err(persistence::Error::ConflictingInput(1))
            ),
            "conflict not quarantined"
        );
        controls = json!({"duplicates":acks,"replayed_revision":repeated.revision,"state_sha256":sha(&repeated.state),"old_writer":"Fenced","conflict_quarantine_id":1});
    }
    let second_start = now()?;
    if before.is_some() {
        sleep(Duration::from_millis(100));
    }
    let next = state.cycle_after_observation()?;
    commit(&mut store, writer, &next, &[], false)?;
    let second = now()?;
    let saved = store
        .frame(writer.scope, None)?
        .ok_or_else(|| eyre!("missing durable head"))?;
    ensure!(
        saved.state == canonical(&next)?.as_bytes() && saved.revision == next.revision as i64,
        "readback mismatch"
    );
    emit(
        json!({"started":cycle_start,"committed":first,"next_start":second_start,"finished":second,"acks":acks,"recovery_controls":controls,"revision":saved.revision,"sha256":sha(&saved.state)}),
    )?;
    let end: String = receive()?;
    ensure!(end == "close", "unexpected release");
    Ok(())
}
