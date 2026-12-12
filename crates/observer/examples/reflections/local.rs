//! Use a separate real reference-runner life after the immutable archived trial.
use super::*;
const BRANCH: &str = "observer-local";
struct Foreground {
    owner: Process,
    address: String,
}
fn launch(
    exe: &Path,
    admin: &str,
    core: &str,
    dir: &Path,
    start: bool,
    profile: Option<(&str, &str)>,
    out: &Path,
) -> Result<Foreground> {
    let mut c = Command::new(exe);
    c.env_clear()
        .env("EMO_DATABASE_URL", admin)
        .env("EMO_OBSERVER_DATABASE_URL", core);
    if let Some((pw, run)) = profile {
        c.env("EMO_REFLECTION_READER", "u11_read")
            .env("EMO_REFLECTION_PASSWORD", pw)
            .env("EMO_REFLECTION_RUN", run);
    }
    if start {
        c.arg("start")
            .arg(dir)
            .args(["resident", BRANCH, "--steps", "3", "--interval-ms", "100"]);
    } else {
        c.arg("resume").arg(dir);
    }
    let mut owner = Process::start(c.stdout(Stdio::null()).stderr(File::create(
        out.join(if start { "start.log" } else { "resume.log" }),
    )?))?;
    for _ in 0..200 {
        let output = Command::new(exe)
            .env("EMO_DATABASE_URL", admin)
            .arg("status")
            .arg(dir)
            .output()?;
        if let Ok(s) = serde_json::from_slice::<Value>(&output.stdout)
            && s["state"]["phase"] == "completed"
            && let Some(url) = s["observer_url"].as_str()
        {
            return Ok(Foreground {
                owner,
                address: url.into(),
            });
        }
        thread::sleep(Duration::from_millis(100));
    }
    owner.stop()?;
    anyhow::bail!("runner failed to reach completed with a browser")
}
fn close(mut life: Foreground, exe: &Path, admin: &str, dir: &Path) -> Result<()> {
    checked(
        Command::new(exe)
            .env("EMO_DATABASE_URL", admin)
            .arg("stop")
            .arg(dir),
    )?;
    life.owner.stop()?;
    Ok(())
}
pub fn run(bin: &Path, admin: &str, core: &str, out: &Path) -> Result<Value> {
    let parent = bin.parent().context("binary directory")?;
    let runner = parent.join("emo-local-runner");
    let post = parent.join("emo-post-reflection");
    let workspace = parent.join("emo-workspace-core");
    let root = out.join("local-runner");
    fs::create_dir(&root)?;
    let dir = root.join("life");
    let life = launch(&runner, admin, core, &dir, true, None, &root)?;
    close(life, &runner, admin, &dir)?;
    let saved: Value = serde_json::from_slice(&fs::read(dir.join("life.json"))?)?;
    let run = saved["run_id"].as_str().context("runner run ID")?;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let secret = uuid::Uuid::new_v4().to_string();
    let mut db = Client::connect(admin, NoTls)?;
    for (role, path, args) in [
        ("u11_cur", "post-reflection/sql/curator.sql", vec![]),
        (
            "u11_write",
            "post-reflection/sql/register.sql",
            vec!["producer=true"],
        ),
        (
            "u11_read",
            "post-reflection/sql/register.sql",
            vec!["producer=false"],
        ),
        (
            "u11_read",
            "observer/annotation/grant.sql",
            vec!["author=u11_read", "writer=false"],
        ),
    ] {
        if path != "observer/annotation/grant.sql" {
            db.batch_execute(&format!("CREATE ROLE {role} LOGIN PASSWORD '{secret}'"))?;
        }
        let mut c = Command::new("psql");
        c.args([
            "-Xq",
            "-v",
            "ON_ERROR_STOP=1",
            "-d",
            admin,
            "-v",
            "agent=resident",
            "-v",
            &format!("branch={BRANCH}"),
            "-v",
            &format!("run={run}"),
            "-v",
            &format!("login={role}"),
        ]);
        for v in args {
            c.args(["-v", v]);
        }
        checked(c.arg("-f").arg(repo.join(path)))?;
    }
    checked(
        Command::new(workspace)
            .env("EMO_DATABASE_URL", admin)
            .args(["derive", "resident", BRANCH, "one-pass", "7"]),
    )?;
    checked(
        Command::new(&post)
            .env(
                "EMO_DATABASE_URL",
                format!("{admin} user=u11_cur password={secret}"),
            )
            .args(["prepare", "resident", BRANCH, run, "5", "7"]),
    )?;
    checked(
        Command::new(post)
            .env(
                "EMO_DATABASE_URL",
                format!("{admin} user=u11_write password={secret}"),
            )
            .arg("produce"),
    )?;
    let before = snap(&mut db)?;
    let life = launch(
        &runner,
        admin,
        core,
        &dir,
        false,
        Some((&secret, run)),
        &root,
    )?;
    let browser = Browser::start(&root)?;
    browser.go(&format!("{}/revision?rev=7", life.address))?;
    click(&browser, "a[href='/reflections?rev=7']")?;
    ensure!(browser.text("main")?.contains(run));
    click(&browser, "#reviews a[href*='job=']")?;
    ensure!(
        browser.text("#experience")?.contains("エネルギー")
            && browser.text("#limited")?.contains("own_energy")
    );
    browser.screenshot(&root.join("actual-runner.png"))?;
    drop(browser);
    close(life, &runner, admin, &dir)?;
    // Rerunning a finished budget may rotate the reference writer epoch but must
    // leave every existing source frame and receipt unchanged.
    let after = snap(&mut db)?;
    ensure!(
        before.logical == after.logical && before.physical.keys().eq(after.physical.keys()),
        "runner observation changed frame projection or relation membership"
    );
    for (table, digest) in &before.physical {
        if table != "emo_store.agent_heads" {
            ensure!(
                after.physical.get(table) == Some(digest),
                "runner observation changed {table}"
            );
        }
    }
    let own = ("resident".to_owned(), BRANCH.to_owned());
    let (initial, final_epoch) = (
        before.epochs.get(&own).context("missing runner head")?,
        after.epochs.get(&own).context("lost runner head")?,
    );
    ensure!(
        final_epoch >= initial
            && before.epochs.keys().eq(after.epochs.keys())
            && before
                .epochs
                .iter()
                .all(|(scope, e)| scope == &own || after.epochs.get(scope) == Some(e)),
        "another branch's writer changed"
    );
    Ok(
        json!({"scope":["resident",BRANCH,run],"review_revision":7,"browser":"actual resumed local-runner observer","frame_evidence":after.logical,"runner_writer_epoch":[initial,final_epoch]}),
    )
}
