//! The script is deliberately shared. Live calls can only supply raw
//! observations. Replay has no live handles and re-derives all decisions.
use super::*;
use slot::{Edition, Series};
use std::{net::SocketAddr, thread::sleep, time::Instant};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    stdout: String,
    stderr: String,
    inode: u64,
    local: String,
}
fn guard(l: &Life, pid: u32) -> String {
    format!(
        "{}\n",
        json!({"event":"worker_role_verified","pid":pid,"login":l.worker,"database":"postgres",
         "leaf":l.leaf,"agent":l.agent,"branch":l.branch})
    )
}
fn address(s: &str) -> Result<SocketAddr> {
    let addr = s
        .strip_prefix("listening ")
        .and_then(|s| s.strip_suffix('\n'))
        .ok_or("missing worker endpoint")?
        .parse::<SocketAddr>()?;
    require!(
        addr.port() > 0 && s == format!("listening 127.0.0.1:{}\n", addr.port()),
        "nonlocal worker"
    );
    Ok(addr)
}
fn listener(pid: u32, addr: SocketAddr) -> Result<(u64, String)> {
    let local = format!("0100007F:{:04X}", addr.port());
    let tcp = fs::read_to_string(format!("/proc/{pid}/net/tcp"))?;
    let row = tcp
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|f| f.len() >= 10 && f[1] == local && f[3] == "0A")
        .ok_or("no loopback listener")?;
    let inode = row[9].parse::<u64>()?;
    let expected = PathBuf::from(format!("socket:[{inode}]"));
    for fd in fs::read_dir(format!("/proc/{pid}/fd"))? {
        if fs::read_link(fd?.path()).is_ok_and(|target| target == expected) {
            return Ok((inode, local));
        }
    }
    Err("listener not owned by worker".into())
}
fn start_worker(t: &mut Trial, l: &Life) -> Result<(Process, Ready)> {
    let cmd = CommandLine::new(
        t,
        "worker-rpc",
        &l.worker,
        &[
            "guarded",
            "--listen",
            "127.0.0.1:0",
            "--port",
            PORT,
            "--database",
            "postgres",
            "--login",
            &l.worker,
            "--socket",
            text(&t.path("s"))?,
            "--inputs",
            text(&l.dir.join("inputs"))?,
            "--blobs",
            text(&l.dir.join("blobs"))?,
            "--keys",
            text(&l.dir.join("keys/worker"))?,
            "--model",
            text(t.plan.path("model")?)?,
            "--llama-completion",
            text(t.plan.path("decoder")?)?,
        ],
    )?
    .worker(l.dir.join("worker"));
    let mut p = t.launch(cmd)?;
    let ready: Ready = t.event("guarded", |_| {
        let pid = p.pid();
        let live = p.live.as_mut().ok_or("missing worker")?;
        let start = Instant::now();
        loop {
            system::active()?;
            live.alive()?;
            if let Ok(stdout) = live.stdout()
                && stdout.ends_with('\n')
            {
                let stderr = live.stderr()?;
                let (inode, local) = listener(pid, address(&stdout)?)?;
                return Ok(Ready {
                    stdout,
                    stderr,
                    inode,
                    local,
                });
            }
            require!(
                start.elapsed() < Duration::from_secs(20),
                "worker startup timeout"
            );
            sleep(Duration::from_millis(10));
        }
    })?;
    let addr = address(&ready.stdout)?;
    require!(
        ready.local == format!("0100007F:{:04X}", addr.port())
            && ready.inode > 0
            && ready.stderr == guard(l, p.pid()),
        "worker authentication or endpoint"
    );
    t.no_clients()?;
    l.check_files(t)?;
    Ok((p, ready))
}
fn stop(t: &mut Trial, l: &Life, p: Process, ready: &Ready) -> Result<()> {
    let done = p.finish(t)?;
    require!(
        done.exit.stdout == ready.stdout
            && done.exit.stderr
                == format!(
                    "{}{}{}",
                    ready.stderr,
                    sampling::execute_log(l),
                    sampling::INFERENCE
                ),
        "missing, extra or mismatched worker execution"
    );
    t.executes += done.exit.stderr.matches(&sampling::execute_log(l)).count();
    t.inferences += done.exit.stderr.matches(sampling::INFERENCE).count();
    l.check_files(t)?;
    t.no_clients()
}

fn listener_gone(t: &mut Trial, ready: &Ready) -> Result<()> {
    let state: Value = t.event("listener-closed", |_| {
        let raw = fs::read_to_string("/proc/self/net/tcp")?;
        let count = raw
            .lines()
            .filter(|line| {
                let row = line.split_whitespace().collect::<Vec<_>>();
                row.len() >= 10
                    && row[3] == "0A"
                    && (row[1] == ready.local || row[9] == ready.inode.to_string())
            })
            .count();
        Ok(json!({"address":ready.local,"inode":ready.inode,"remaining":count}))
    })?;
    closed_listener(&state, &ready.local, ready.inode)
}
pub fn closed_listener(state: &Value, local: &str, inode: u64) -> Result<()> {
    require!(
        inode > 0 && state == &json!({"address":local,"inode":inode,"remaining":0}),
        "old worker listener remains"
    );
    Ok(())
}

pub fn expected(setup: bool) -> Value {
    let real = usize::from(!setup) * 2;
    let mut launches = json!({"initdb":1,"postgres":2,"psql":10,"examples/lab-pki":2,
        "reference-run init":1,"reference-run step":3,"emo-workspace-core derive":3,
        "episode-memory material":2,"episode-memory capture":5,
        "episode-memory inbox":if setup{1}else{8},"episode-memory history":if setup{3}else{4},
        "report-coordinator series":if setup{19}else{30}});
    let mut ops = json!({"prepare":2,"issue":2,"recover":2,"inspect":if setup{8}else{10},"retire":if setup{5}else{6}});
    if !setup {
        launches["worker-rpc guarded"] = json!(2);
        launches["episode-memory read"] = json!(2);
        ops["dispatch"] = json!(4);
        ops["decide"] = json!(4);
    }
    json!({"launches":launches,"operations":ops,"snapshots":if setup{14}else{17},
        "direct":if setup{52}else{75},"verified_pids":if setup{52}else{77},
        "acks":if setup{32}else{48},"by_revision":if setup{[[10,17],[9,15]]}else{[[16,26],[14,22]]},
        "events":if setup{4}else{8},"transactions":if setup{6}else{10},
        "issued":2,"retired":2,"consumed":real,"execute":real,"decoder":real,"proposed":real,"offered":real,"heard":real,
        "private_records":real,"lists":if setup{1}else{3},"individual":if setup{0}else{5},"recaptures":2,
        "histories":if setup{json!([4,6,6])}else{json!([6,4,8,8])}})
}

struct State {
    history: life::History,
    series: Series,
    reads: records::Reads,
    keys: life::Keys,
    prior: Option<Snapshot>,
    private: bool,
    points: Vec<Value>,
    workers: Vec<Value>,
    listeners: BTreeSet<u64>,
    metrics: Vec<Value>,
}

impl State {
    fn new(t: &mut Trial) -> Result<Self> {
        Ok(Self {
            history: life::History::new(t)?,
            series: Series::default(),
            reads: records::Reads::default(),
            keys: life::Keys::default(),
            prior: None,
            private: false,
            points: vec![],
            workers: vec![],
            listeners: BTreeSet::new(),
            metrics: vec![],
        })
    }
    fn point(&mut self, t: &mut Trial, label: &str, unchanged: bool) -> Result<()> {
        let db = t.snapshot(label)?;
        if let Some(old) = &self.prior {
            if unchanged {
                require!(old == &db, "reread, closure or restart changed state");
            } else {
                source::transition(old, &db)?;
            }
        }
        self.metrics = source::point(t, &self.history, &self.series, &db, self.private)?;
        for x in &mut self.series.items {
            x.verified = true;
        }
        let (mut business, mut sequences) = (0, 0);
        for (name, rows) in &db.rows {
            if name.ends_with("_seq") {
                sequences += rows.len();
            } else {
                business += rows.len();
            }
        }
        let mut acks = 0;
        for r in &self.series.calls {
            acks += array(&r["ack_ns"])?.len();
        }
        self.points.push(json!({"name":label,"proof":t.seq(),"interval":[t.first,t.cursor],
            "origin":2*self.history.steps.len()+1,"derived":2*self.history.visits.len()+1,
            "business_rows":business,"sequence_rows":sequences,"direct":t.launches.values().sum::<usize>(),
            "verified_pids":t.pids.len(),"acks":acks,
            "series_calls":self.series.calls.len(),"memory_calls":self.reads.calls.len(),
            "events":db.rows(source::EVENTS)?.len(),"retired":db.rows(source::RETIREMENTS)?.len(),
            "candidates":db.rows(source::CANDIDATES)?.len(),"heard":db.rows(source::HEARD)?.len(),"records":db.rows(source::RECORDS)?.len()}));
        self.prior = Some(db);
        Ok(())
    }
    fn prepare(&mut self, t: &mut Trial, revision: u64, step: bool) -> Result<()> {
        let i = self.series.items.len();
        require!(
            revision == 2 * i as u64 + 3
                && self
                    .series
                    .items
                    .iter()
                    .all(|x| x.retirement.is_some() && x.verified && x.life.closed),
            "previous version still active"
        );
        if step {
            self.history.step(t)?;
        }
        self.history.derive(t, revision)?;
        let life = Life::prepare(t, &self.history, revision, &mut self.keys)?;
        self.series.items.push(Edition::new(life));
        self.series.run(t, i, "prepare")?;
        self.series.run(t, i, "inspect")?;
        self.series.items[i].life.inputs(t)?;
        self.series.items[i]
            .life
            .freeze(t, self.series.items[..i].last().map(|x| &x.life))?;
        if i == 1 {
            self.keys = life::Keys::default();
        }
        Ok(())
    }
    fn setup_pair(&mut self, t: &mut Trial) -> Result<()> {
        for i in 0..2 {
            let labels = [["S1", "S2", "S3"], ["S5", "S6", "S7"]][i];
            self.prepare(t, 3 + 2 * i as u64, i == 0)?;
            self.point(t, labels[0], false)?;
            self.series.run(t, i, "issue")?;
            self.point(t, labels[1], false)?;
            self.history.step(t)?;
            self.series.run(t, i, "recover")?;
            self.series.run(t, i, "inspect")?;
            self.point(t, labels[2], false)?;
            self.series.items[i].life.close(t)?;
            if i == 0 {
                self.series.run(t, 0, "retire")?;
                self.point(t, "S4", false)?;
            }
        }
        Ok(())
    }

    fn operate(&mut self, t: &mut Trial, i: usize) -> Result<()> {
        let x = &self.series.items[i];
        require!(
            !t.plan.setup
                && x.verified
                && x.life.n == 1
                && !x.life.closed
                && self.workers.len() == i
                && self.series.items[..i]
                    .iter()
                    .all(|p| p.verified && p.life.closed && p.retirement.is_some()),
            "worker overlap or wrong life"
        );
        slot::no_step(x.life.n, false)?;
        let (worker, ready) = start_worker(t, &x.life)?;
        let pid = worker.pid();
        let begin = worker.birth.before.ns;
        let addr = address(&ready.stdout)?.to_string();
        require!(
            self.listeners.insert(ready.inode),
            "reused listener identity"
        );
        self.series.run(t, i, "issue")?;
        let d = self.series.start(t, i, "dispatch", Some(&addr))?;
        let trace = sampling::observe(t, &self.series.items[i].life, &worker, &d);
        let dispatch = d.finish(t)?;
        self.series.delivered(t, i, dispatch, addr, trace?)?;
        // Only the normal process statuses and child proof are inspected
        // before deciding. Full replay checks must precede any retirement.
        self.series.run(t, i, "decide")?;
        let item = &mut self.series.items[i];
        stop(t, &item.life, worker, &ready)?;
        listener_gone(t, &ready)?;
        self.workers.push(json!({"revision":item.life.revision,"pid":pid,"from":begin,"gone_by":t.cursor,"listener":ready}));
        let data = item.delivery.as_mut().ok_or("incomplete response")?;
        data.output = audit::blob(t, &item.life)?;
        item.life.close(t)?;
        require!(
            audit::blob(t, &item.life)? == data.output,
            "closed output changed"
        );
        self.series.run(t, i, "inspect")
    }
    fn offered_pair(&mut self, t: &mut Trial) -> Result<()> {
        for i in 0..2 {
            let labels = [["P3", "O3", "Q3"], ["P5", "O5", "Q5"]][i];
            let revision = 3 + 2 * i as u64;
            self.prepare(t, revision, true)?;
            self.point(t, labels[0], false)?;
            self.operate(t, i)?;
            self.point(t, labels[1], false)?;
            self.reads.inbox(t, &self.series, revision)?;
            self.point(t, labels[2], true)?;
            if i == 0 {
                self.series.run(t, 0, "retire")?;
                self.point(t, "R3", false)?;
            }
        }
        self.reads.hear(t, &mut self.series, 0, 5)?;
        self.reread(t)?;
        self.point(t, "H3", false)
    }
    fn reread(&mut self, t: &mut Trial) -> Result<()> {
        self.series.run(t, 0, "inspect")?;
        self.series.run(t, 1, "inspect")?;
        self.series.run(t, 0, "retire")
    }
    fn after_restart(&mut self, t: &mut Trial) -> Result<()> {
        let setup = t.plan.setup;
        self.reread(t)?;
        if !setup {
            self.reads.inbox(t, &self.series, 5)?;
            self.reads.hear(t, &mut self.series, 0, 5)?;
        }
        self.point(t, if setup { "S10" } else { "F11" }, true)?;
        self.series.run(t, 1, "retire")?;
        self.point(t, if setup { "S11" } else { "R5" }, false)?;
        if !setup {
            self.reads.hear(t, &mut self.series, 1, 5)?;
            self.point(t, "H5", false)?;
            self.history.step(t)?;
        }
        self.history.derive(t, 7)?;
        let projection = if setup {
            None
        } else {
            Some(self.reads.pre_capture_history(t)?)
        };
        self.point(t, if setup { "S12" } else { "F14" }, false)?;
        if let Some(v) = projection {
            let db = self.prior.as_ref().ok_or("missing seven")?;
            require!(
                v == records::projection(db.rows(source::RECORDS)?, 7)?,
                "premature or reordered memory"
            );
        }
        self.reads.recapture(t, &self.series, &self.history)?;
        self.private = !setup;
        self.point(t, if setup { "S13" } else { "F15" }, setup)?;
        if setup {
            self.reads.inbox(t, &self.series, 7)?;
        }
        let db = self.prior.as_ref().ok_or("no capture")?;
        let total = if setup { 6 } else { 8 };
        self.reads.history(t, db, 6, 4)?;
        self.reads.history(t, db, 7, total)?;
        if !setup {
            for x in &self.series.items {
                self.reads.read(t, db, &x.life)?;
            }
        }
        self.reads.recapture(t, &self.series, &self.history)?;
        self.reads.history(t, db, 7, total)?;
        if !setup {
            self.point(t, "F16", true)?;
            for i in 0..2 {
                self.reads.hear(t, &mut self.series, i, 7)?;
            }
        }
        for i in 0..2 {
            if !setup {
                for command in ["dispatch", "decide", "recover"] {
                    self.series.run(t, i, command)?;
                }
            }
            self.series.run(t, i, "inspect")?;
            self.series.run(t, i, "retire")?;
        }
        self.point(t, if setup { "S14" } else { "F17" }, true)?;
        for item in &self.series.items {
            item.life.check_files(t)?;
            if let Some(d) = &item.delivery {
                require!(
                    audit::blob(t, &item.life)? == d.output,
                    "final output changed"
                );
            }
        }
        Ok(())
    }

    fn report(&self, t: &Trial, restart: Value) -> Result<Value> {
        let setup = t.plan.setup;
        let db = self.prior.as_ref().ok_or("missing final verification")?;
        let events = db.rows(source::EVENTS)?;
        let stages = |stage: &str| events.iter().filter(|r| r["stage"] == stage).count();
        let mut proposed = 0;
        for r in events.iter().filter(|r| r["stage"] == "receive") {
            let body: Value = strict(&db::authenticated(r, "body", "body_sha")?)?;
            proposed += usize::from(body["evidence"]["status"] == "proposed");
        }
        let mut ops = BTreeMap::<&str, usize>::new();
        let mut by_rev = [[0usize; 2]; 2];
        let mut seen = BTreeSet::new();
        let mut previous = 0;
        for r in &self.series.calls {
            let op = string(&r["op"])?;
            *ops.entry(op).or_default() += 1;
            let at = match number(&r["revision"])? {
                3 => 0,
                5 => 1,
                _ => return Err("unknown revision".into()),
            };
            let pid = u32::try_from(number(&r["pid"])?)?;
            require!(
                t.pids.contains(&pid) && seen.insert(pid) && previous <= number(&r["interval"][0])?,
                "missing PID or simultaneous publications"
            );
            previous = number(&r["interval"][2])?;
            by_rev[at][0] += 1;
            by_rev[at][1] += array(&r["ack_ns"])?.len();
        }
        let counts = self.series.counts();
        let private = db
            .rows(source::RECORDS)?
            .iter()
            .filter(|r| r["available"] == 7 && r["origin"] == 5)
            .count();
        let actual = json!({"launches":t.launches,"operations":ops,"snapshots":self.points.len(),
            "direct":t.launches.values().sum::<usize>(),"verified_pids":t.pids.len(),"acks":by_rev[0][1]+by_rev[1][1],
            "by_revision":by_rev,"events":events.len(),"transactions":events.len()+counts.retired,
            "issued":stages("issue"),"retired":counts.retired,"consumed":stages("consume"),
            "execute":t.executes,"decoder":t.inferences,"proposed":proposed,"offered":counts.offered,"heard":counts.heard,
            "private_records":private,"lists":self.reads.lists,"individual":self.reads.hearings,
            "recaptures":self.reads.recaptures,"histories":self.reads.histories});
        require!(
            actual == expected(setup)
                && self.workers.len() == t.inferences
                && self.series.items.len() == 2
                && self
                    .series
                    .items
                    .iter()
                    .all(|x| x.life.closed && x.verified && x.retirement.is_some())
                && t.seq() <= 510,
            "execution, proof count or closure mismatch"
        );
        worker_intervals(&self.workers)?;
        let reports=self.series.items.iter().map(|x|json!({"revision":x.life.revision,"id":x.life.id,
            "source_episode":x.life.m["source_episode"],"task":x.life.control.task_id,"attempt":x.life.control.attempt_id,
            "retirement":x.retirement.as_ref().map(|r|&r["fingerprint"])})).collect::<Vec<_>>();
        Ok(
            json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C08":"NOT_RUN","C17":"NOT_RUN",
            "subjective_experience_verdict":"not_determined","contract":"reference-report-series-trial/1",
            "setup_only":setup,"agent":self.history.agent,"life":1,"branch":self.history.branch,"revisions":[3,5],
            "source_head_after":7,"derived_head_after":7,"reports":reports,"counts":actual,
            "workers":self.workers,"restart":restart,"max_concurrent_decoders":usize::from(!setup),
            "redelivery":0,"model_reservation_bytes":if setup{0}else{MODEL_BYTES},"model_cumulative_bytes":MODEL_BYTES*t.inferences as u64,
            "observations":self.metrics,"series_calls":self.series.calls,"memory_calls":self.reads.calls,"points":self.points,
            "receipt_episode_first_history_revision":(!setup).then_some(7),"world_speech":0}),
        )
    }
}
pub fn worker_intervals(rows: &[Value]) -> Result<()> {
    let mut last = 0;
    let mut seen = BTreeSet::new();
    for (i, row) in rows.iter().enumerate() {
        let from = number(&row["from"])?;
        let end = number(&row["gone_by"])?;
        require!(
            row["revision"] == 2 * i + 3
                && seen.insert(number(&row["pid"])?)
                && last <= from
                && from < end,
            "worker overlap or missing shutdown"
        );
        last = end;
    }
    Ok(())
}

fn partial(t: &mut Trial) {
    if !t.replay && system::active().is_ok() {
        let _ = t.step(
            "halt",
            json!({"stopped_after":t.seq(),"last_observation_ns":t.cursor,
            "launches":t.launches,"known_pids":t.pids,"confirmed_execute":t.executes,
            "confirmed_inference":t.inferences,"unverified_effects":"unknown","retry":false}),
        );
        let _ = t.snapshot("partial-before-stop");
    }
}

pub fn script(t: &mut Trial) -> Result<Value> {
    let setup = t.plan.setup;
    t.initdb()?;
    let (pg, first) = t.start_db()?;
    let mut state = State::new(t).inspect_err(|_| partial(t))?;
    (if setup {
        state.setup_pair(t)
    } else {
        state.offered_pair(t)
    })
    .inspect_err(|_| partial(t))?;
    state
        .point(t, if setup { "S8" } else { "F09" }, true)
        .inspect_err(|_| partial(t))?;
    let previous = t.stop_db(pg)?;
    let (pg, second) = t.start_db()?;
    let ready = t.cursor;
    first.restarted(&second).inspect_err(|_| partial(t))?;
    state
        .point(t, if setup { "S9" } else { "F10" }, true)
        .inspect_err(|_| partial(t))?;
    state.after_restart(t).inspect_err(|_| partial(t))?;
    let last = t.stop_db(pg)?;
    let start = previous
        .exit
        .requested
        .as_ref()
        .ok_or("missing PG shutdown request")?
        .ns;
    let timing = json!({"count":1,"old":previous.birth.pid(),"new":last.birth.pid(),
        "stop_ns":previous.exit.ended.ns-start,"start_ns":ready-last.birth.before.ns,"interval_ns":ready-start});
    state.report(t, timing)
}
