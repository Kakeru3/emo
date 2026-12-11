//! Exercise the ordinary observer with a stopped T11r PostgreSQL fixture, in a private copy.
#[allow(dead_code)]
#[path = "verify_annotations/browser.rs"]
mod browser;
#[allow(dead_code)]
#[path = "verify_annotations/fixture.rs"]
mod fixture;
use anyhow::{Context, Result, ensure};
#[path = "reflections/local.rs"]
mod local;
use browser::Browser;
use fixture::{Process, checked};
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    net::TcpListener,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use tempfile::TempDir;

struct Cluster {
    data: PathBuf,
    socket: TempDir,
    port: u16,
    log: PathBuf,
    running: bool,
}
impl Cluster {
    fn start(&mut self) -> Result<()> {
        checked(
            Command::new("pg_ctl")
                .arg("-D")
                .arg(&self.data)
                .args([
                    "-o",
                    &format!(
                        "-k {} -p {} -c listen_addresses=''",
                        self.socket.path().display(),
                        self.port
                    ),
                    "-l",
                ])
                .arg(&self.log)
                .args(["-w", "start"]),
        )?;
        self.running = true;
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        checked(
            Command::new("pg_ctl")
                .arg("-D")
                .arg(&self.data)
                .args(["-m", "fast", "-w", "stop"]),
        )?;
        self.running = false;
        Ok(())
    }
    fn url(&self) -> String {
        format!(
            "host={} port={} dbname=emo_u11",
            self.socket.path().display(),
            self.port
        )
    }
}
impl Drop for Cluster {
    fn drop(&mut self) {
        if self.running {
            let _ = self.stop();
        }
    }
}
fn snap(db: &mut Client) -> Result<BTreeMap<String, String>> {
    use std::io::Read;
    let mut tx = db
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let mut tables = BTreeMap::new();
    for row in tx.query("SELECT format('%I.%I',schemaname,tablename) FROM pg_tables WHERE schemaname IN ('emo_store','emo_reference_world','emo_annotation','emo_reflection') ORDER BY 1",&[])? {
        let table:String=row.get(0);
        let mut bytes=Vec::new();
        tx.copy_out(&format!("COPY (SELECT r.* FROM {table} r ORDER BY to_jsonb(r)::text COLLATE \"C\") TO STDOUT BINARY"))?.read_to_end(&mut bytes)?;
        tables.insert(table,emo_contracts::sha256(&bytes));
    }
    tx.commit()?;
    ensure!(
        tables.contains_key("emo_store.core_frames")
            && tables.contains_key("emo_reflection.outputs")
            && tables.contains_key("emo_annotation.notes")
    );
    Ok(tables)
}
fn get(path: &str) -> Result<(u16, String)> {
    let mut res = browser::client().get(path).call()?;
    Ok((res.status().as_u16(), res.body_mut().read_to_string()?))
}
fn app(
    bin: &Path,
    core: &str,
    branch: &str,
    login: Option<(&str, &str)>,
    root: &Path,
) -> Result<(Process, String)> {
    let port = fixture::port()?;
    let addr = format!("http://127.0.0.1:{port}");
    let mut c = Command::new(bin);
    c.env_clear()
        .env("EMO_DATABASE_URL", core)
        .args([
            "--agent",
            "resident",
            "--branch",
            branch,
            "--port",
            &port.to_string(),
        ])
        .stdout(Stdio::null())
        .stderr(File::create(root.join(format!("observer-{port}.log")))?);
    if let Some((role, pw)) = login {
        c.env("EMO_REFLECTION_READER", role)
            .env("EMO_REFLECTION_PASSWORD", pw)
            .env("EMO_REFLECTION_RUN", "c07");
    }
    let p = Process::start(&mut c)?;
    for _ in 0..180 {
        if get(&format!("{addr}/history")).is_ok_and(|r| r.0 == 200) {
            return Ok((p, addr));
        }
        thread::sleep(Duration::from_millis(75));
    }
    anyhow::bail!("observer did not start")
}
fn click(browser: &Browser, selector: &str) -> Result<()> {
    let id = browser.element(selector)?;
    browser.cmd("POST", &format!("/element/{id}/click"), Some(json!({})))?;
    Ok(())
}
fn positive(browser: &Browser, source: &str, db: &mut Client, root: &Path) -> Result<Value> {
    let sql = "SELECT j.job,j.record_id,j.message_id,j.revision,encode(sha256(j.evidence),'hex'),to_char(o.recorded_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') FROM emo_reflection.jobs j JOIN emo_reflection.outputs o USING(job) WHERE j.agent_id='resident' AND j.branch_id='life' ORDER BY j.revision";
    let reviews = db.query(sql, &[])?;
    ensure!(reviews.len() == 100);
    let annotations=db.query("SELECT record_id::text,label,to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') FROM emo_annotation.notes WHERE agent_id='resident' AND branch_id='life' ORDER BY sequence",&[])?;
    ensure!(annotations.len() == 2);
    let first: &str = reviews[0].get(0);
    let issued: &str = annotations[0].get(2);
    let last: &str = annotations[1].get(2);
    let old: &str = annotations[0].get(1);
    let correction: &str = annotations[1].get(1);
    let early = "1900-01-01T00:00:00.000000Z";
    let query = |rev, at: &str| format!("{source}/reflections?rev={rev}&at={at}");
    let (_, before) = get(&query(203, early))?;
    ensure!(
        !before.contains(first) && !before.contains(old),
        "future UTC record displayed"
    );
    let (_, past) = get(&query(3, last))?;
    ensure!(
        !past.contains(first) && past.contains(correction),
        "simulation revision cutoff or independent note time failed"
    );
    let (_, one) = get(&query(203, issued))?;
    ensure!(
        one.contains(old) && !one.contains(correction),
        "future correction displayed"
    );
    let corrected = annotations[1].get::<_, &str>(0);
    ensure!(get(&format!("{}&note={corrected}", query(203, issued)))?.0 == 404);
    ensure!(get(&format!("{}&job={first}", query(202, last)))?.0 == 404);
    let mut visible = Vec::new();
    for p in 0..9 {
        let (_, page) = get(&format!("{}&p={p}", query(203, last)))?;
        for row in &reviews {
            let job: &str = row.get(0);
            if page.contains(&format!("job={job}\"")) {
                visible.push(job.to_owned());
            }
        }
    }
    ensure!(
        visible
            == reviews
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect::<Vec<_>>(),
        "page sequence omitted or duplicated a reflection"
    );
    for row in &reviews {
        let job: &str = row.get(0);
        let event: &str = row.get(1);
        let action: &str = row.get(2);
        let (status, detail) = get(&format!("{}&job={job}", query(203, last)))?;
        ensure!(
            status == 200
                && detail.contains(&format!("/data/input/{event}"))
                && detail.contains(&format!("/data/receipt/{action}"))
                && detail.contains("次回の観察で確かめること"),
            "incomplete source detail for {job}"
        );
    }
    // The two notes have the same scope and revision; only UTC separates them.
    let nav = "nav a[href^='/reflections?']";
    let assert_old_cut = || -> Result<()> {
        let notes = browser.text("#notes")?;
        ensure!(
            notes.contains(old) && !notes.contains(correction),
            "ordinary navigation leaked the later correction"
        );
        let field = browser.element("input[name=at]")?;
        let at = browser.cmd("GET", &format!("/element/{field}/property/value"), None)?;
        let field = browser.element("input[name=rev]")?;
        let rev = browser.cmd("GET", &format!("/element/{field}/property/value"), None)?;
        ensure!(
            at == issued && rev == "203",
            "navigation changed one of the historical bounds"
        );
        Ok(())
    };
    browser.go(&format!("{}&job={first}", query(203, issued)))?;
    click(browser, nav)?;
    assert_old_cut()?;
    click(browser, &format!("a[href*='job={first}']"))?;
    click(browser, "#experience a[href^='/data/receipt/']")?;
    click(browser, nav)?;
    assert_old_cut()?;
    click(browser, "#notes a[href^='/data/state/']")?;
    click(browser, "a[href^='/revision?rev=3&']")?;
    click(browser, "a[href^='/compare?left=']")?;
    click(browser, "form[action='/compare'] button")?;
    click(browser, nav)?;
    assert_old_cut()?;
    click(browser, "nav a[href^='/history?']")?;
    click(browser, "a[href^='/history?before=']")?;
    click(browser, "a[href^='/revision?rev=']")?;
    click(browser, nav)?;
    assert_old_cut()?;
    click(browser, "header a.brand")?;
    click(browser, nav)?;
    assert_old_cut()?;
    browser.screenshot(&root.join("historical-cutoff.png"))?;
    click(
        browser,
        "form[action='/reflections'] a[href='/reflections']",
    )?;
    ensure!(
        browser.text("#notes")?.contains(correction),
        "explicit latest view did not advance"
    );
    browser.go(&format!("{source}/reflections?rev=203&job={first}"))?;
    let pinned = browser.cmd("GET", "/url", None)?;
    let pinned = pinned.as_str().context("canonical detail URL")?;
    ensure!(
        pinned.contains("rev=203&at=") && pinned.contains(&format!("job={first}")),
        "legacy detail was not pinned"
    );
    click(browser, nav)?;
    browser.cmd("POST", "/back", Some(json!({})))?;
    browser.cmd("POST", "/refresh", Some(json!({})))?;
    ensure!(
        browser.cmd("GET", "/url", None)? == pinned
            && browser.text("#experience")?.contains("avoid-loss"),
        "back/refresh changed the resolved legacy detail"
    );
    browser.go(&format!("{source}/revision?rev=3"))?;
    click(browser, "nav a[href='/reflections?rev=3']")?;
    ensure!(
        browser
            .text("#reviews")?
            .contains("この範囲に記録はありません"),
        "revision navigation opened later reviews"
    );
    browser.go(&format!("{source}/revision?rev=203"))?;
    click(browser, "a[href='/reflections?rev=203']")?;
    ensure!(browser.text("h1")?.contains("振り返り"));
    click(browser, &format!("a[href*='job={first}']"))?;
    for (css, expected) in [
        ("#experience", "avoid-loss"),
        ("#limited", "own_energy"),
        ("#interpretation", "確信度 0"),
        ("#interpretation", "次回"),
        ("#notes", correction),
    ] {
        ensure!(
            browser.text(css)?.contains(expected),
            "{css} lacks {expected}"
        );
    }
    browser.screenshot(&root.join("detail.png"))?;
    let input = reviews[0].get::<_, &str>(1);
    let msg = reviews[0].get::<_, &str>(2);
    click(
        browser,
        &format!("#experience a[href^='/data/receipt/{msg}?']"),
    )?;
    ensure!(browser.text("pre")?.contains(msg), "clicked wrong receipt");
    for (kind, id) in [
        ("command", msg),
        ("receipt", msg),
        ("input", input),
        ("state", "3"),
    ] {
        let (_, raw) = get(&format!("{source}/export/{kind}/{id}"))?;
        let expected:String=match kind {
          "receipt"=>db.query_one("SELECT encode(sha256(evidence),'hex') FROM emo_store.dispatch_receipts WHERE agent_id='resident' AND branch_id='life' AND message_id=$1",&[&id])?.get(0),
          "command"=>db.query_one("SELECT encode(digest,'hex') FROM emo_store.outbound_messages WHERE agent_id='resident' AND branch_id='life' AND message_id=$1",&[&id])?.get(0),
          "input"=>db.query_one("SELECT encode(digest,'hex') FROM emo_store.input_journal WHERE agent_id='resident' AND branch_id='life' AND record_id=$1",&[&id])?.get(0),
          _=>db.query_one("SELECT encode(state_digest,'hex') FROM emo_store.core_frames WHERE agent_id='resident' AND branch_id='life' AND revision=3",&[])?.get(0)};
        ensure!(emo_contracts::sha256(raw.as_bytes()) == format!("sha256:{expected}"));
    }
    browser.go(&query(203, last))?;
    click(browser, "#notes a[href*='note=']")?;
    ensure!(browser.text("#notes")?.contains(old) && !browser.text("#notes")?.contains(correction));
    let (_, stable) = get(&format!("{}&job={first}", query(203, last)))?;
    Ok(
        json!({"historical_navigation_chains":5,"explicit_latest":true,"fixed_legacy_url_on_back_refresh":true,"reviews":visible.len(),"notes":annotations.len(),"ids_sha256":emo_contracts::sha256(visible.join("\n").as_bytes()),"fixed_detail_sha256":emo_contracts::sha256(stable.as_bytes()),"utc_before":early,"first_note":issued,"corrected_at":last,"source_revision":3,"review_revision":203,"source_event":input,"source_action":msg}),
    )
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [archive, bin, out] = args.as_slice() else {
        anyhow::bail!("verify_reflections STOPPED_T11R_PGDATA EMO_OBSERVER_BINARY NEW_OUTPUT");
    };
    ensure!(
        !archive.join("postmaster.pid").exists() && archive.join("PG_VERSION").is_file(),
        "stopped PostgreSQL 17 fixture required"
    );
    fs::DirBuilder::new().mode(0o700).create(out)?;
    let data = out.join("postgres");
    checked(
        Command::new("cp")
            .args(["-a", "--reflink=auto"])
            .arg(archive)
            .arg(&data),
    )?;
    let mut pg = Cluster {
        data,
        socket: tempfile::tempdir()?,
        port: TcpListener::bind("127.0.0.1:0")?.local_addr()?.port(),
        log: out.join("postgres.log"),
        running: false,
    };
    pg.start()?;
    Client::connect(
        &pg.url().replace("dbname=emo_u11", "dbname=template1"),
        NoTls,
    )?
    .batch_execute("CREATE DATABASE emo_u11 TEMPLATE postgres")?;
    let mut db = Client::connect(&pg.url(), NoTls)?;
    let pw = uuid::Uuid::new_v4().to_string();
    let core_pw = uuid::Uuid::new_v4().to_string();
    db.batch_execute(&format!("CREATE ROLE u11_core LOGIN PASSWORD '{core_pw}'; GRANT USAGE ON SCHEMA emo_store TO u11_core; GRANT SELECT ON ALL TABLES IN SCHEMA emo_store TO u11_core; ALTER ROLE observer PASSWORD '{pw}'; ALTER ROLE annotator PASSWORD '{pw}'"))?;
    let core = format!("{} user=u11_core password={core_pw}", pg.url());
    let before = snap(&mut db)?;
    let mut measured = Vec::new();
    for cycle in ["warm", "cold"] {
        let evidence = out.join(cycle);
        fs::create_dir(&evidence)?;
        let (mut ui, url) = app(bin, &core, "life", Some(("observer", &pw)), out)?;
        let browser = Browser::start(&evidence)?;
        let mut connection = Client::connect(&pg.url(), NoTls)?;
        measured.push(positive(&browser, &url, &mut connection, &evidence)?);
        fs::write(
            evidence.join("test.json"),
            serde_json::to_vec_pretty(measured.last().unwrap())?,
        )?;
        drop(browser);
        ui.stop()?;
        drop(connection);
        if cycle == "warm" {
            drop(db);
            pg.stop()?;
            pg.start()?;
            db = Client::connect(&pg.url(), NoTls)?;
        }
    }
    ensure!(measured[0] == measured[1], "cold view differs");
    let branch: String = db
        .query_one(
            "SELECT derived_branch FROM emo_reflection.jobs LIMIT 1",
            &[],
        )?
        .get(0);
    for (branch, role, expected) in [
        ("life", None, "閲覧できません"),
        ("life", Some(("annotator", pw.as_str())), "閲覧できません"),
        (
            branch.as_str(),
            Some(("observer", pw.as_str())),
            "この範囲に記録はありません",
        ),
    ] {
        let (mut child, url) = app(bin, &core, branch, role, out)?;
        let (status, page) = get(&format!("{url}/reflections?rev=203"))?;
        ensure!(
            status == 200
                && page.contains(expected)
                && !page.contains("result.visit.1")
                && !page.contains("一般化していた前"),
            "cross profile scope"
        );
        ensure!(get(&format!("{url}/revision?rev=3"))?.0 == 200);
        child.stop()?;
    }
    db.batch_execute("ALTER SCHEMA emo_reflection RENAME TO u11_missing_profile")?;
    let (mut no_table, url) = app(bin, &core, "life", Some(("observer", &pw)), out)?;
    ensure!(
        get(&format!("{url}/reflections?rev=203"))?
            .1
            .contains("閲覧できません")
            && get(&format!("{url}/history"))?.0 == 200
    );
    no_table.stop()?;
    db.batch_execute("ALTER SCHEMA u11_missing_profile RENAME TO emo_reflection")?;
    ensure!(snap(&mut db)? == before, "source tables changed");
    fs::write(
        out.join("unchanged-tables.json"),
        serde_json::to_vec_pretty(&before)?,
    )?;
    let runner = local::run(bin, &pg.url(), &core, out)?;
    println!(
        "{}",
        json!({"local_runner":runner,"warm_and_cold":measured[0],"immutable_tables":before.len(),"physical_browser":"Firefox","owned_pg_copy":true})
    );
    drop(db);
    pg.stop()?;
    Ok(())
}
