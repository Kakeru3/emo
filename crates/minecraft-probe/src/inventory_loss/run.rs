//! 事前登録、私有子プロセスの起動順、試行の保存と冷再読。
use super::*;
use database::{Cluster, Replay, Rows};
use stage::{Stage, Survey};
use std::os::unix::fs::PermissionsExt;

fn contract() -> Value {
    json!({"profile":PROFILE,"class":["REFERENCE_ONLY","NOT_QUALIFIED"],"qualification":"C11 NOT_RUN",
        "clock":"CLOCK_MONOTONIC ns","protocol":777,"java":"26.3","pumpkin":"78a398a077bf4dbc74e42f718a9b042478a47a65",
        "image":SERVER,"base":BASE_SHA,"effective":NORMALIZED,"azalea":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7",
        "manifest":hash(include_bytes!("../../Cargo.toml")),"lock":hash(include_bytes!("../../Cargo.lock")),
        "fixture":hash(include_bytes!("../../fixture/inventory-loss-v1.md")),
        "postgres":"17.12 raw synchronous","participants":[ACTOR,OTHER],"order":["prepare","inspect","commit","single_transfer","deadline","return","cold_read"],
        "worlds":2,"interceptions":1,"max_actions_per_world":1,"limits_ms":[4000,600,750,250,12000,240000],
        "frame_max":FRAME,"original_max":MAX,"trial_max":1073741824,"required":["P1","P2","P3","P4","P5","P6"]})
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignment {
    pub life: Life,
    pub intercept: bool,
    pub port: Option<u16>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Acquisition {
    Synthetic {
        history: Life,
    },
    Physical {
        accepted_commit: String,
        pumpkin: PathBuf,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub id: String,
    pub target: PathBuf,
    pub mode: Mode,
    pub acquisition: Acquisition,
    pub assignments: [Assignment; 2],
    pub contract: Value,
    pub program: String,
    pub inode: (u64, u64),
    pub uid: u32,
    pub bin: PathBuf,
    pub utc: u64,
    pub boot: String,
}
fn private_base() -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var("EMO_INVENTORY_LOSS_ROOT")?);
    machine::private(&dir)?;
    ensure!(
        dir.metadata()?.permissions().mode() & 0o777 == 0o700
            && !dir.starts_with(env!("CARGO_MANIFEST_DIR"))
            && !dir.ancestors().any(|p| p.join(".git").exists()),
        "unregistered output base"
    );
    Ok(dir)
}
// 引数だけで分かる拒否は保存先や PG の実行物を調べる前に返す。
// 登録原本の再読にも同じ条件を使う。
fn physical_identity(commit: &str, ports: [Option<u16>; 2]) -> Result<()> {
    ensure!(
        commit.len() == 40
            && commit.bytes().all(|c| c.is_ascii_hexdigit())
            && commit != "10426a13a8834e232dcc2242175bffb8fca4c536",
        "physical commit"
    );
    ensure!(
        ports.iter().all(|port| port.is_some_and(|p| p >= 1024)) && ports[0] != ports[1],
        "physical ports"
    );
    Ok(())
}
impl Plan {
    fn register(acquisition: Acquisition, ports: Option<[u16; 2]>) -> Result<Self> {
        if let Acquisition::Physical {
            accepted_commit, ..
        } = &acquisition
        {
            physical_identity(
                accepted_commit,
                ports.map(|p| p.map(Some)).unwrap_or_default(),
            )?;
        }
        let base = private_base()?;
        let owner = Process::read(std::process::id())?;
        let id = random()?;
        let mode = match acquisition {
            Acquisition::Synthetic { .. } => Mode::Synthetic,
            Acquisition::Physical { .. } => Mode::Physical,
        };
        let first = random()?.as_bytes()[0] & 1 != 0;
        let one = |i: usize| -> Result<Assignment> {
            Ok(Assignment {
                life: Life::new(mode)?,
                intercept: if i == 0 { first } else { !first },
                port: ports.map(|p| p[i]),
            })
        };
        let plan = Self {
            id: id.clone(),
            target: base.join(&id),
            mode,
            acquisition,
            assignments: [one(0)?, one(1)?],
            contract: contract(),
            program: owner.exe,
            inode: image(owner.pid)?,
            uid: owner.uid,
            bin: database::binaries()?,
            utc: utc()?,
            boot: owner.boot,
        };
        plan.validate(mode, true)?;
        let key = write_new(&plan.target.with_extension("plan"), &plan)?;
        save(&plan.target.with_extension("plan-sha256"), key.as_bytes())?;
        Ok(plan)
    }
    fn validate(&self, mode: Mode, new: bool) -> Result<()> {
        ensure!(
            self.mode == mode
                && self.contract == contract()
                && self.target == private_base()?.join(&self.id)
                && self.utc > 0
                && self.bin == database::binaries()?
                && self.uid == unsafe { libc::geteuid() },
            "registration scope"
        );
        let mut names = BTreeSet::new();
        for id in self
            .assignments
            .iter()
            .flat_map(|a| a.life.ids())
            .chain(std::iter::once(self.id.as_str()))
        {
            ensure!(
                id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && names.insert(id),
                "invalid or duplicate registration ID"
            );
        }
        let owner = Process::read(std::process::id())?;
        ensure!(
            self.program == owner.exe
                && self.inode == image(owner.pid)?
                && (!new || self.boot == owner.boot)
                && self.assignments[0].intercept != self.assignments[1].intercept
                && self.assignments.iter().all(|a| a.life.mode == mode),
            "registered binary or assignments"
        );
        match (&self.acquisition, mode) {
            (Acquisition::Synthetic { history }, Mode::Synthetic) => {
                ensure!(
                    self.assignments.iter().all(|a| a.port.is_none())
                        && history.mode == mode
                        && history
                            .ids()
                            .iter()
                            .all(|v| v.len() == 32 && names.insert(v)),
                    "synthetic plan"
                );
            }
            (
                Acquisition::Physical {
                    accepted_commit,
                    pumpkin,
                },
                Mode::Physical,
            ) => {
                physical_identity(accepted_commit, self.assignments.each_ref().map(|a| a.port))?;
                stage::fixed_server(pumpkin)?;
            }
            _ => bail!("mixed registration"),
        }
        if new {
            ensure!(
                !self.target.try_exists()?
                    && !self.target.with_extension("terminal-sha256").try_exists()?,
                "registration already consumed"
            );
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Participant {
    pub id: Identity,
    pub signals: Vec<SignalAt>,
    pub exited: u64,
}
impl Participant {
    pub fn time(&self, s: Signal) -> Result<u64> {
        self.signals
            .iter()
            .find(|e| e.event == s)
            .map(|e| e.at)
            .ok_or_else(|| eyre!("missing {s:?}"))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub fresh: bool,
    pub workers: BTreeMap<Role, Participant>,
    pub authorized: u64,
}
impl Session {
    pub fn worker(&self, role: Role) -> Result<&Participant> {
        self.workers
            .get(&role)
            .ok_or_else(|| eyre!("missing participant"))
    }
}

pub(super) fn dir(root: &Path, a: &Assignment, fresh: bool) -> PathBuf {
    root.join(&a.life.world).join(&a.life.login[fresh as usize])
}
fn worker(workers: &mut BTreeMap<Role, Worker>, role: Role) -> Result<&mut Worker> {
    workers
        .get_mut(&role)
        .ok_or_else(|| eyre!("missing role {role:?}"))
}
fn session(
    root: &Path,
    a: &Assignment,
    owner: &Process,
    db: &Cluster,
    fresh: bool,
    mut stage: Option<&mut Stage>,
) -> Result<Session> {
    use Role::*;
    use Signal::*;
    let path = dir(root, a, fresh);
    mkdir(&path)?;
    let mut workers = launch(&path, fresh, owner)?;
    let gateway = workers[&Gateway].id.clone();
    let socket_fd: i32 = db
        .dsn
        .split_whitespace()
        .next()
        .and_then(|v| v.rsplit('/').next())
        .ok_or_else(|| eyre!("socket FD"))?
        .parse()?;
    let mut startup = BTreeMap::new();
    for (&role, w) in &workers {
        startup.insert(
            role,
            Admit {
                owner: owner.clone(),
                me: w.id.clone(),
                gateway: gateway.clone(),
                life: a.life.clone(),
                fresh,
                port: if role.game() { a.port } else { None },
                intercept: (role == Relay).then_some(a.intercept),
                postgres_fd: (role == Coordinator).then_some(socket_fd),
            },
        );
    }
    write_new(&path.join("admission.json"), &startup)?;
    let authorized = now()?;
    for (&role, w) in &workers {
        let body = encode(&startup[&role])?;
        ensure!(
            body.len() <= FRAME && w.admin.0.send(body.as_bytes())? == body.len(),
            "admission frame"
        );
    }
    for w in workers.values_mut() {
        w.expect(Authorized)?;
    }
    for role in [Receiver, Gateway] {
        let w = worker(&mut workers, role)?;
        if let Some(s) = stage.as_deref_mut() {
            s.join(w, fresh)?;
        } else {
            w.signal(Join)?;
            w.expect(Joined)?;
        }
    }
    if let Some(s) = stage.as_deref_mut() {
        s.checks(!fresh)?;
    }
    for role in [Receiver, Gateway] {
        let w = worker(&mut workers, role)?;
        w.signal(Inspect)?;
        w.expect(Ready)?;
    }
    for w in workers.values_mut() {
        w.child.alive()?;
        ensure!(
            image(w.id.process.pid)? == w.id.image,
            "replaced participant"
        );
    }
    worker(&mut workers, Coordinator)?.signal(Begin)?;
    if !fresh {
        worker(&mut workers, Relay)?.signal(Begin)?;
    }
    worker(&mut workers, Receiver)?.signal(Begin)?;
    if !fresh {
        worker(&mut workers, Receiver)?.expect(Ready)?;
    }
    worker(&mut workers, Gateway)?.signal(Begin)?;
    if !fresh {
        worker(&mut workers, Gateway)?.expect(Enqueued)?;
        worker(&mut workers, Receiver)?.signal(Observe)?;
    }
    worker(&mut workers, Gateway)?.expect(Complete)?;
    worker(&mut workers, Coordinator)?.expect(Complete)?;
    if !fresh {
        worker(&mut workers, Relay)?.expect(Complete)?;
        worker(&mut workers, Receiver)?.signal(Inspect)?;
    }
    worker(&mut workers, Receiver)?.expect(Complete)?;
    if let Some(s) = stage.as_deref_mut() {
        s.checks(false)?;
    }
    for role in [Gateway, Receiver] {
        let w = worker(&mut workers, role)?;
        w.signal(Seal)?;
        w.expect(Sealed)?;
    }
    let mut completed = BTreeMap::new();
    for (role, mut w) in workers {
        w.signal(Leave)?;
        w.child.wait(12)?;
        let exited = now()?;
        w.recording.finish()?;
        ensure!(
            exited < until(w.signals.last().unwrap().at, 12 * SECONDS)?,
            "participant exit limit"
        );
        completed.insert(
            role,
            Participant {
                id: w.id,
                signals: w.signals,
                exited,
            },
        );
        if role.game()
            && let Some(s) = stage.as_deref_mut()
        {
            s.departed(role, fresh)?;
        }
    }
    let summary = Session {
        fresh,
        workers: completed,
        authorized,
    };
    write_new(&path.join("participants.json"), &summary)?;
    Ok(summary)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct World {
    pub began: u64,
    pub sessions: [Session; 2],
    pub survey: Survey,
    pub ended: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    pub plan: Plan,
    pub owner: Process,
    pub registration: String,
    pub pg: database::Identity,
    pub worlds: Vec<World>,
    pub history: Option<Replay>,
    pub gathered: u64,
    pub stopped: u64,
    pub files: BTreeMap<String, (u64, String)>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Archives {
    pub first: GameLog,
    pub partner: GameLog,
    pub returned: GameLog,
    pub other_return: GameLog,
    pub relay: RelayLog,
    pub coordinator: database::Coordinator,
    pub resumed: database::Coordinator,
}
fn participant<T: journal::Record>(
    dir: &Path,
    session: &Session,
    role: Role,
    ends: &mut journal::Ends,
    controls: bool,
) -> Result<T> {
    let saved: Recorded<T> = read(&dir.join(format!("{role:?}.json")))?;
    let bytes = raw(&dir.join(format!("{role:?}.events")))?;
    ends.participant(session, role, &saved, &bytes, controls)?;
    Ok(saved.record)
}
fn collect_world(plan: &Plan, a: &Assignment, owner: &Process, db: &Cluster) -> Result<World> {
    let began = now()?;
    let budget = timing::Budget::world(began)?;
    let path = plan.target.join(&a.life.world);
    mkdir(&path)?;
    let mut stage = match &plan.acquisition {
        Acquisition::Physical { pumpkin, .. } => Some(Stage::start(
            &path,
            &a.life,
            owner,
            pumpkin,
            a.port.ok_or_else(|| eyre!("missing port"))?,
        )?),
        Acquisition::Synthetic { .. } => None,
    };
    let first = session(&plan.target, a, owner, db, false, stage.as_mut())?;
    let fresh = session(&plan.target, a, owner, db, true, stage.as_mut())?;
    let survey = if let Some(s) = stage {
        s.shutdown()?
    } else {
        Survey::Synthetic {
            source: "local_drop".into(),
            balances: [[2, 0], [1, 1], [1, 1]],
            saved: [1, 1],
            mark: random()?,
        }
    };
    let world = World {
        began,
        sessions: [first, fresh],
        survey,
        ended: now()?,
    };
    ensure!(
        world.ended < until(world.began, 240 * SECONDS)?,
        "world deadline"
    );
    write_new(&path.join("world.json"), &world)?;
    budget.close()?;
    Ok(world)
}
pub(super) fn archives(e: &Evidence, index: usize, controls: bool) -> Result<Archives> {
    let a = &e.plan.assignments[index];
    let first = dir(&e.plan.target, a, false);
    let next = dir(&e.plan.target, a, true);
    let [s, n] = &e.worlds[index].sessions;
    let mut initial = journal::Ends::default();
    let mut fresh = journal::Ends::default();
    let records = Archives {
        first: participant(&first, s, Role::Gateway, &mut initial, controls)?,
        partner: participant(&first, s, Role::Receiver, &mut initial, controls)?,
        returned: participant(&next, n, Role::Gateway, &mut fresh, controls)?,
        other_return: participant(&next, n, Role::Receiver, &mut fresh, controls)?,
        relay: participant(&first, s, Role::Relay, &mut initial, controls)?,
        coordinator: participant(&first, s, Role::Coordinator, &mut initial, controls)?,
        resumed: participant(&next, n, Role::Coordinator, &mut fresh, controls)?,
    };
    initial.check(false, controls)?;
    fresh.check(true, controls)?;
    Ok(records)
}
fn index(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, (u64, String)>,
    size: &mut u64,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| eyre!("path"))?
            .to_owned();
        let m = path.symlink_metadata()?;
        ensure!(
            !m.is_symlink() && m.uid() == unsafe { libc::geteuid() },
            "archive ownership"
        );
        if m.is_dir() {
            if relative != "pg" && relative != "pg-socket" {
                index(root, &path, out, size)?;
            }
            continue;
        }
        if relative == "terminal.json" {
            continue;
        }
        let bytes = raw(&path)?;
        *size = until(*size, bytes.len() as u64)?;
        ensure!(
            *size <= 1024 * MAX / 16 && out.len() < 8192,
            "trial archive budget"
        );
        File::open(&path)?.sync_all()?;
        out.insert(relative, (m.len(), hash(&bytes)));
    }
    Ok(())
}
fn files(root: &Path) -> Result<BTreeMap<String, (u64, String)>> {
    let mut out = BTreeMap::new();
    index(root, root, &mut out, &mut 0)?;
    Ok(out)
}
fn store_usage(root: &Path) -> Result<u64> {
    let mut n = 0;
    for entry in fs::read_dir(root)? {
        let p = entry?.path();
        let m = p.symlink_metadata()?;
        ensure!(
            !m.is_symlink() && m.uid() == unsafe { libc::geteuid() },
            "unexpected storage link"
        );
        n = until(
            n,
            if m.is_dir() {
                store_usage(&p)?
            } else {
                m.len()
            },
        )?;
    }
    Ok(n)
}
pub(super) fn seal<T: Serialize + DeserializeOwned>(b: &[u8], expected: &str) -> Result<T> {
    ensure!(
        b.len() as u64 <= MAX && hash(b) == expected,
        "external digest mismatch"
    );
    decode(b)
}
fn registration(root: &Path, key: &str, new: bool, mode: Mode) -> Result<Plan> {
    let parent = root.parent().ok_or_else(|| eyre!("registration target"))?;
    ensure!(
        parent == private_base()? && raw(&root.with_extension("plan-sha256"))? == key.as_bytes(),
        "registration key"
    );
    let p: Plan = seal(&raw(&root.with_extension("plan"))?, key)?;
    ensure!(root == p.target, "registration target");
    p.validate(mode, new)?;
    Ok(p)
}
fn acquire(root: &Path, key: &str, mode: Mode) -> Result<Value> {
    let plan = registration(root, key, true, mode)?;
    mkdir(root)?;
    eprintln!("private.transfer_loss.v1 {mode:?} root={}", root.display());
    let result = execute(plan, key);
    if let Err(e) = &result {
        write_new(
            &root.join("failure.json"),
            &json!({"status":"INCOMPLETE","error":format!("{e:#}"),"at":now()?,"utc":utc()?}),
        )?;
    }
    result
}
fn execute(plan: Plan, key: &str) -> Result<Value> {
    let root = &plan.target;
    let gathered = now()?;
    let budget = timing::Budget::postgres(gathered, 0)?;
    let owner = Process::read(std::process::id())?;
    write_new(&root.join("registration.json"), &(&plan, &owner, gathered))?;
    let db = Cluster::start(root, None)?;
    let pg = db.identity.clone();
    database::check_pg(&pg, &owner)?;
    write_new(&root.join("database.json"), &pg)?;
    let mut worlds = vec![];
    for a in &plan.assignments {
        timing::proceed()?;
        let world = collect_world(&plan, a, &owner, &db).inspect_err(|_| {
            if let Err(e) = database::recover(&db.dsn, &a.life) {
                eprintln!("recovery failed {e:#}");
            }
        })?;
        worlds.push(world);
        ensure!(
            store_usage(root)? < 1024 * 1024 * 1024,
            "trial storage exhausted"
        );
    }
    timing::proceed()?;
    let history = if let Acquisition::Synthetic { history } = &plan.acquisition {
        let a = plan
            .assignments
            .iter()
            .find(|a| !a.intercept)
            .ok_or_else(|| eyre!("missing normal arm"))?;
        let recorded =
            read::<Recorded<database::Coordinator>>(&dir(root, a, false).join("Coordinator.json"))?
                .record;
        let reply = recorded
            .resolution
            .and_then(|v| v.reply)
            .ok_or_else(|| eyre!("no delivered response"))?;
        Some(database::replay(&db.dsn, history, &reply)?)
    } else {
        None
    };
    timing::proceed()?;
    let rows = database::rows(&db.dsn)?;
    write_new(&root.join("rows.json"), &rows)?;
    db.stop()?;
    budget.close()?;
    let evidence = Evidence {
        owner,
        registration: key.into(),
        pg,
        worlds,
        history,
        gathered,
        stopped: now()?,
        files: files(root)?,
        plan: plan.clone(),
    };
    let summary = audit::evaluate(&evidence, &rows, false)?;
    let terminal = write_new(&root.join("terminal.json"), &evidence)?;
    ensure!(
        store_usage(root)? <= 1024 * 1024 * 1024 && now()? < until(gathered, 900 * SECONDS)?,
        "trial limit"
    );
    save(&root.with_extension("terminal-sha256"), terminal.as_bytes())?;
    Ok(
        json!({"root":root,"registration":key,"terminal":terminal,"acquisition":plan.mode,"observations":summary}),
    )
}
fn verify(root: &Path, registration_key: &str, terminal: &str, mode: Mode) -> Result<Value> {
    machine::private(root)?;
    let plan = registration(root, registration_key, false, mode)?;
    ensure!(
        raw(&root.with_extension("terminal-sha256"))? == terminal.as_bytes()
            && !root.join("failure.json").try_exists()?,
        "terminal key or incomplete"
    );
    let e: Evidence = seal(&raw(&root.join("terminal.json"))?, terminal)?;
    ensure!(
        e.plan == plan
            && e.registration == registration_key
            && e.owner.pid != std::process::id()
            && e.files == files(root)?,
        "archive mismatch or same process"
    );
    let rows: Rows = read(&root.join("rows.json"))?;
    let outcome = audit::evaluate(&e, &rows, mode == Mode::Synthetic)?;
    let used = e
        .stopped
        .checked_sub(e.gathered)
        .ok_or_else(|| eyre!("reversed PG clock"))?;
    let budget = timing::Budget::postgres(now()?, used)?;
    let cold = Cluster::start(root, Some(&e.pg))?;
    timing::proceed()?;
    let before = database::rows(&cold.dsn)?;
    ensure!(before == rows, "cold PG changed");
    ensure!(
        audit::evaluate(&e, &before, false)? == outcome,
        "inconsistent replay"
    );
    let after = database::rows(&cold.dsn)?;
    let new_id = cold.identity.clone();
    cold.stop()?;
    budget.close()?;
    ensure!(
        before == after
            && files(root)? == e.files
            && hash(&raw(&root.join("terminal.json"))?) == terminal
            && store_usage(root)? <= 1024 * 1024 * 1024,
        "replay modified evidence"
    );
    Ok(
        json!({"profile":PROFILE,"pg_cold":new_id,"evidence":terminal,"registration":registration_key,"acquisition":mode,
        "observations":outcome,"classification":"REFERENCE_ONLY / NOT_QUALIFIED","C11":"NOT_RUN"}),
    )
}
pub(super) fn cli(args: &[String]) -> Result<()> {
    let result = match args {
        [cmd] if cmd == "plan" => contract(),
        [cmd] if cmd == "synthetic-pair" => {
            let p = Plan::register(
                Acquisition::Synthetic {
                    history: Life::new(Mode::Synthetic)?,
                },
                None,
            )?;
            acquire(&p.target, &hash(encode(&p)?.as_bytes()), Mode::Synthetic)?
        }
        [cmd, commit, server, p1, p2] if cmd == "register-physical" => {
            let p = Plan::register(
                Acquisition::Physical {
                    accepted_commit: commit.clone(),
                    pumpkin: server.into(),
                },
                Some([p1.parse()?, p2.parse()?]),
            )?;
            json!({"root":p.target,"registration":hash(encode(&p)?.as_bytes()),"mode":p.mode})
        }
        [cmd, root, key] if cmd == "acquire-physical" => {
            ensure!(
                std::env::var("EMO_TRANSFER_PHYSICAL_APPROVAL").as_deref() == Ok(key.as_str())
                    && key.len() == 64,
                "physical approval required"
            );
            acquire(Path::new(root), key, Mode::Physical)?
        }
        [cmd, root, key, end] if cmd == "verify-synthetic" => {
            verify(Path::new(root), key, end, Mode::Synthetic)?
        }
        [cmd, root, key, end] if cmd == "verify-physical" => {
            verify(Path::new(root), key, end, Mode::Physical)?
        }
        _ => bail!("unknown inventory-loss command"),
    };
    println!("{}", encode(&result)?);
    Ok(())
}
