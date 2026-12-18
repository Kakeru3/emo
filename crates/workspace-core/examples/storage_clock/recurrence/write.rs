//! Two writer lifetimes. Setup owns claim/IPC, the cycle loop only sees
//! fixed inputs. Staging is abandoned on any Store error, without retries.
use super::{
    Branch, CUT, CUT_EXIT, END, branches,
    cycle::{self, Run},
    load_model, now_ns, readback, receive, send, validate,
    worker::{self, Claim, Protocol, Reply},
};
use crate::{Trial, file_sha, pg, put, read, state::id};
use anyhow::{Context, Result, ensure};
use burn::tensor::Device;
use emo_training_model::{Forward, Profile, RecurrentPass};
use persistence::{
    Commit, Delivery, Error, FrameStorage, Message, Scope, Source, Store, Writer, digest,
};
use postgres::{Client, NoTls};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io,
    process::{self, Child, Command, Stdio},
};
use trace_export::sha;

#[derive(Serialize, Deserialize, Clone)]
pub struct JournalAck {
    pub record: String,
    pub sequence: i64,
    pub duplicate: bool,
    pub payload_sha256: String,
    pub source: String,
    pub source_seq: i64,
    pub acknowledged_ns: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Ack {
    pub pid: u32,
    pub epoch: i64,
    pub branch: String,
    pub tick: u32,
    pub revision: i64,
    pub begin_ns: u64,
    pub journal: Vec<JournalAck>,
    pub compute_ns: u64,
    pub commit_ns: u64,
    pub state_sha256: String,
    pub ack_ns: u64,
}

pub fn spawn(trial: &Trial, url: &str, resume: Option<String>) -> Result<Child> {
    let mut child = Command::new("/proc/self/exe")
        .arg("--recurrence-writer")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    send(
        child.stdin.as_mut().context("writer setup")?,
        &(trial, url, resume, process::id()),
    )?;
    Ok(child)
}

struct Stream<'a> {
    run: Run,
    branch: Branch<'a>,
    writer: Writer<'a>,
    response: Option<&'a Reply>,
}

fn restore(
    store: &mut Store,
    writer: Writer,
    branch: Branch<'_>,
    device: &Device,
    boundary: &Value,
) -> Result<Run> {
    let scope = writer.scope;
    let frame = store.frame(scope, None)?.context("missing head")?;
    ensure!(
        frame.revision == 302
            && frame.writer_epoch == 1
            && frame.commit_id == "rev-302"
            && frame.inputs == ["input-301"]
            && frame.message_ids.is_empty()
            && store.pending_inputs(scope)?.is_empty(),
        "unexpected recovery head"
    );
    let raw = store
        .input(scope, "input-301")?
        .context("missing cutting observation")?;
    let state = readback::decode(&frame.state)?;
    let head = readback::cut_head(branch, &state, &raw, &frame.state)?;
    ensure!(head == *boundary, "wrong recovery pin");
    let records = store.outbox(scope, None)?;
    ensure!(
        records.len() == 1
            && records[0].delivery == Delivery::Unknown
            && records[0].id == worker::TASK
            && records[0].committed_epoch == 1
            && records[0].revision == 1,
        "unresolved dispatch missing"
    );
    let old = Writer { scope, epoch: 1 };
    let denied = store.commit(
        old,
        Commit {
            id: "fenced",
            expected_revision: 302,
            state: &frame.state,
            digest: frame.digest,
            inputs: &[],
            messages: &[],
        },
    );
    ensure!(
        matches!(denied, Err(Error::Fenced))
            && matches!(store.claim(writer, worker::TASK), Err(Error::PriorEpoch)),
        "old writer or task remained authorized"
    );
    let saved = postcard::to_allocvec(&state.frame.latent)?;
    let forward = Forward::restore(
        postcard::from_bytes(&saved)?,
        Profile::Full,
        CUT.into(),
        device,
    )
    .map_err(anyhow::Error::msg)?;
    ensure!(
        postcard::to_allocvec(&forward.save())? == saved,
        "restore changed saved latent"
    );
    Ok(Run {
        forward,
        previous: Some(state),
        parent: Some(hex::encode(frame.digest)),
    })
}

impl Stream<'_> {
    fn ingest(
        &self,
        store: &mut Store,
        record: String,
        source: &str,
        seq: i64,
        bytes: &[u8],
    ) -> Result<JournalAck> {
        let origin = Source {
            world_id: "synthetic",
            world_epoch: 1,
            world_boot_id: self.branch.agent,
            source_id: source,
            source_boot_id: self.branch.agent,
            source_seq: seq,
        };
        let ack = store.ingest(self.writer, &record, origin, bytes)?;
        Ok(JournalAck {
            record,
            sequence: ack.sequence,
            duplicate: ack.duplicate,
            payload_sha256: sha(bytes),
            source: source.into(),
            source_seq: seq,
            acknowledged_ns: now_ns(),
        })
    }

    fn step(
        &mut self,
        store: &mut Store,
        pass: &RecurrentPass<'_>,
        t: u32,
        log: &mut File,
    ) -> Result<()> {
        let begin_ns = now_ns();
        let input = cycle::observe(self.branch, t, self.run.previous.as_ref())?;
        let mut journal = Vec::new();
        if let Some(bytes) = input.payload()? {
            let observation = self.ingest(store, id(t), "energy", t.into(), &bytes)?;
            ensure!(!observation.duplicate, "repeated observation");
            journal.push(observation);
        }
        let mut result = None;
        if matches!(t, 302 | 303) {
            let reply = self.response.context("missing staged reply")?;
            let bytes = serde_json::to_vec(reply)?;
            let ack = self.ingest(store, worker::RESULT.into(), worker::VERSION, 1, &bytes)?;
            ensure!(ack.duplicate == (t == 303), "worker duplicate ACK");
            if !ack.duplicate {
                result = Some(reply);
            }
            journal.push(ack);
        }
        let inputs = journal
            .iter()
            .filter(|a| !a.duplicate)
            .map(|a| a.record.as_str())
            .collect::<Vec<_>>();
        let compute_ns = now_ns();
        let candidate = self.run.candidate(self.branch, pass, input, result)?;
        let bytes = postcard::to_allocvec(&candidate)?;
        let hash = digest(&bytes);
        let request = serde_json::to_vec(&candidate.request)?;
        let outbox = [Message {
            id: worker::TASK,
            payload: &request,
        }];
        let commit_ns = now_ns();
        let revision = store.commit(
            self.writer,
            Commit {
                id: &format!("rev-{}", t + 1),
                expected_revision: t.into(),
                state: &bytes,
                digest: hash,
                inputs: &inputs,
                messages: if t == 0 { &outbox } else { &[] },
            },
        )?;
        let ack_ns = now_ns();
        ensure!(revision == i64::from(t + 1), "revision ACK");
        self.run.parent = Some(hex::encode(hash));
        self.run.previous = Some(candidate);
        send(
            log,
            &Ack {
                pid: process::id(),
                epoch: self.writer.epoch,
                branch: self.branch.name.into(),
                tick: t,
                revision,
                begin_ns,
                journal,
                compute_ns,
                commit_ns,
                state_sha256: hex::encode(hash),
                ack_ns,
            },
        )?;
        if let Some(reply) = result {
            // This acknowledges receipt, independent of the persisted refusal.
            store.confirm(self.writer, worker::TASK, &serde_json::to_vec(reply)?)?;
        }
        Ok(())
    }

    fn claim(&self, store: &mut Store) -> Result<Claim> {
        let payload = store.claim(self.writer, worker::TASK)?;
        let claimed_ns = now_ns();
        ensure!(
            payload
                == serde_json::to_vec(&self.run.previous.as_ref().context("no birth")?.request)?
                && matches!(
                    store.claim(self.writer, worker::TASK),
                    Err(Error::AlreadyClaimed)
                ),
            "duplicate dispatch"
        );
        Ok(Claim {
            payload,
            claimed_ns,
        })
    }
}

pub fn writer() -> Result<()> {
    let mut pipe = io::stdin().lock();
    let (trial, url, resume, parent): (Trial, String, Option<String>, u32) = receive(&mut pipe)?;
    validate(&trial, parent)?;
    ensure!(
        url.strip_prefix("host=/tmp/emo-clock-")
            .and_then(|s| s.strip_suffix(" port=5432 dbname=postgres user=clock_owner"))
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric())),
        "invalid writer host"
    );
    let mut db = Client::connect(&url, NoTls)?;
    let row = db.query_one(
        "SELECT current_setting('data_directory'),to_regnamespace('emo_store') IS NULL",
        &[],
    )?;
    ensure!(
        std::path::Path::new(row.try_get::<_, &str>(0)?) == trial.dir.join("pgdata")
            && row.try_get::<_, bool>(1)? == resume.is_none(),
        "unexpected PGDATA"
    );
    let mut store = Store::connect(&url)?;
    let device = Device::flex();
    let model = load_model(&device)?;
    let pass = RecurrentPass::inference(&model, &device);
    let mut heads = Value::Null;
    let protocol = if let Some(pin) = &resume {
        let value = read(&trial.dir, "protocol.json")?;
        ensure!(
            &file_sha(trial.dir.join("protocol.json"))? == pin,
            "reply file changed"
        );
        let p: Protocol = serde_json::from_value(value)?;
        p.check(branches(&trial))?;
        let boundary = read(&trial.dir, "boundary.json")?;
        ensure!(
            boundary["tables_sha256"] == p.tables_sha256
                && boundary["ack_sha256"] == file_sha(trial.dir.join("writer-1.jsonl"))?
                && pg::fingerprint(&url)? == p.tables_sha256,
            "previous history changed"
        );
        heads = boundary["heads"].clone();
        Some(p)
    } else {
        None
    };
    store.init_with_frame_storage(Some(FrameStorage::Raw))?;
    let epoch = if resume.is_some() { 2 } else { 1 };
    let mut streams = Vec::new();
    for (index, branch) in branches(&trial).into_iter().enumerate() {
        let scope = Scope {
            agent_id: branch.agent,
            branch_id: branch.name,
        };
        let writer = store.acquire(scope)?;
        ensure!(writer.epoch == epoch, "wrong epoch");
        let run = if resume.is_some() {
            restore(&mut store, writer, branch, &device, &heads[index])?
        } else {
            ensure!(
                store.frame(scope, None)?.is_none()
                    && store.pending_inputs(scope)?.is_empty()
                    && store.outbox(scope, None)?.is_empty(),
                "nonempty branch"
            );
            Run {
                forward: Forward::new(Profile::Full, &device),
                previous: None,
                parent: None,
            }
        };
        streams.push(Stream {
            run,
            branch,
            writer,
            response: protocol.as_ref().map(|p| &p.workers[index].reply),
        });
    }
    let mut log = File::create_new(trial.dir.join(format!("writer-{epoch}.jsonl")))?;
    let ticks = if epoch == 1 {
        for stream in &mut streams {
            stream.step(&mut store, &pass, 0, &mut log)?;
        }
        log.sync_all()?;
        send(
            io::stdout(),
            &[streams[0].claim(&mut store)?, streams[1].claim(&mut store)?],
        )?;
        // Setup only. This pipe closes before the normal cycle loop.
        let start: u64 = receive(&mut pipe)?;
        ensure!(now_ns() >= start, "invalid start");
        1..=CUT
    } else {
        put(
            &trial.dir,
            "resume.json",
            &json!({"writer":process::id(),"protocol_sha256":resume,
            "heads":heads,"restored":["one","two"],"previous_epoch":1,"writer_epoch":2,
            "old_commit":"Fenced","reclaim":"PriorEpoch","ready_ns":now_ns()}),
        )?;
        CUT + 1..=END
    };
    drop(pipe);
    for t in ticks {
        for stream in &mut streams {
            stream
                .step(&mut store, &pass, t, &mut log)
                .with_context(|| format!("{} tick {t}", stream.branch.name))?;
        }
    }
    log.sync_all()?;
    if epoch == 1 {
        // Exit without dropping the two active histories or the live connections.
        process::exit(CUT_EXIT);
    }
    Ok(())
}
