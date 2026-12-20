//! The writer and the cold reader never share process state. The only
//! authority to open the trial comes from this invocation's private pipe.
use super::*;
use series::{Ready, Series, Setup};

fn ipc_owner(process: &Process) -> Value {
    json!([
        process.pid,
        process.start.to_string(),
        format!("sha256:{}", process.sha256)
    ])
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    fixed: String,
    process: Process,
    database: cluster::Identity,
    registration: [String; 2],
    series: [String; 2],
    sql: String,
    summary: String,
    initdb: String,
}
impl Manifest {
    pub(super) fn check_files(&self, area: &Path, fixed: &str) -> Result<()> {
        ensure!(self.fixed == fixed, "pre-registration");
        for (name, digest) in [
            ("fixed.json", &self.fixed),
            ("first.setup", &self.registration[0]),
            ("second.setup", &self.registration[1]),
            ("first.json", &self.series[0]),
            ("second.json", &self.series[1]),
            ("sql.json", &self.sql),
            ("summary.json", &self.summary),
            ("initdb.log", &self.initdb),
        ] {
            ensure!(
                &file_hash(&area.join(name))? == digest,
                "changed original: {name}"
            );
        }
        Ok(())
    }
    fn audit(&self, area: &Path, rows: &[ledger::History]) -> Result<Value> {
        let pair: [Series; 2] = [
            load(area, "first.json", &self.series[0])?,
            load(area, "second.json", &self.series[1])?,
        ];
        let setups: [Setup; 2] = [
            load(area, "first.setup", &self.registration[0])?,
            load(area, "second.setup", &self.registration[1])?,
        ];
        series::verify_peers(&pair, &ipc_owner(&self.process))?;
        let rebuilt = series::audit(&setups, &pair, rows)?;
        let sql: Vec<ledger::History> = load(area, "sql.json", &self.sql)?;
        let summary: Value = load(area, "summary.json", &self.summary)?;
        ensure!(rows == sql.as_slice(), "SQL history across recovery");
        exact(&rebuilt, &summary, "summary")?;
        Ok(rebuilt)
    }
}
fn emit(hash: &str) -> Result<()> {
    ensure!(
        hash.len() == 71 && hash.starts_with("sha256:"),
        "digest framing"
    );
    let mut out = io::stdout().lock();
    out.write_all(hash.as_bytes())?;
    out.flush()?;
    Ok(())
}

pub(super) fn capture() -> Result<()> {
    let (grant, area) = Grant::receive(false)?;
    let process = Process::me()?;
    let cluster = cluster::Cluster::start(&area, None)?;

    let a = Ready::prepare(20)?;
    let setup_a = save(&area, "first.setup", &a.setup)?;
    let first = a.run(&cluster.db, 1)?;
    let first_hash = save(&area, "first.json", &first)?;

    let b = Ready::prepare(6)?;
    let setup_b = save(&area, "second.setup", &b.setup)?;
    let second = b.run(&cluster.db, 5)?;
    let second_hash = save(&area, "second.json", &second)?;

    let rows = cluster.db.snapshot()?;
    let sql = save(&area, "sql.json", &rows)?;
    let setups = [
        load(&area, "first.setup", &setup_a)?,
        load(&area, "second.setup", &setup_b)?,
    ];
    let pair = [
        load(&area, "first.json", &first_hash)?,
        load(&area, "second.json", &second_hash)?,
    ];
    series::verify_peers(&pair, &ipc_owner(&process))?;
    let summary = series::audit(&setups, &pair, &rows)?;
    let list = Manifest {
        fixed: grant.fixed,
        process,
        database: cluster.db.identity.clone(),
        registration: [setup_a, setup_b],
        series: [first_hash, second_hash],
        sql,
        summary: save(&area, "summary.json", &summary)?,
        initdb: file_hash(&area.join("initdb.log"))?,
    };
    emit(&save(&area, "manifest.json", &list)?)?;
    let mut ack = [0; 1];
    io::stdin().lock().read_exact(&mut ack)?;
    ensure!(&ack == b"!", "no external verification");
    ensure!(cluster.db.snapshot()? == rows, "changed before stop");
    let stop = cluster.stop()?;
    emit(&save(&area, "shutdown.json", &stop)?)
}

pub(super) fn recover() -> Result<()> {
    let (grant, area) = Grant::receive(true)?;
    let me = Process::me()?;
    let list: Manifest = load(
        &area,
        "manifest.json",
        grant.archive.as_deref().ok_or_eyre("no originals")?,
    )?;
    list.check_files(&area, &grant.fixed)?;
    let stop: Value = load(
        &area,
        "shutdown.json",
        grant.shutdown.as_deref().ok_or_eyre("no shutdown")?,
    )?;
    ensure!(
        stop["mode"] == "immediate"
            && stop["stopped"] == true
            && stop["signal"] == libc::SIGQUIT
            && stop["log"] == file_hash(&area.join("postgres.log"))?
            && list.process.pid != me.pid
            && list.process.sha256 == me.sha256
            && list.process.ppid == me.ppid,
        "restart not tied to the original child"
    );
    let cluster = cluster::Cluster::start(&area, Some(&list.database))?;
    let rows = cluster.db.snapshot()?;
    let summary = list.audit(&area, &rows)?;
    let identity = cluster.db.identity.clone();
    let stopped = cluster.stop()?;
    list.check_files(&area, &grant.fixed)?;
    let result = json!({"process":me,"database":identity,"summary":summary,"shutdown":stopped,
        "before":grant.archive,"crash":grant.shutdown,"redo":"observed","snapshot":fingerprint(&rows)?});
    emit(&save(&area, "verified.json", &result)?)
}
