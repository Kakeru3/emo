//! Public CLI and loopback HTTP controls. Never persist a real access URL.
use super::*;
use children::Guard;
use oracle::{h, value};
use std::{
    io::{BufRead, BufReader, Read},
    net::TcpStream,
    sync::mpsc,
};

fn launch(ctx: &Run, path: &Path, pin: &str) -> Result<(Guard, String)> {
    ctx.check()?;
    let mut cmd = Command::new(ctx.bin.join(APP));
    let mut guard = Guard(
        clean(&mut cmd)?
            .arg("--source")
            .arg(path)
            .args(["--source-sha256", pin, "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let out = guard.0.stdout.take().context("stdout")?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(out.take(1024))
            .read_line(&mut line)
            .map(|_| line);
        let _ = tx.send(result);
    });
    let line = rx
        .recv_timeout(Duration::from_secs(40))
        .context("起動待ち")??;
    Ok((guard, line))
}
pub struct Server {
    guard: Guard,
    host: String,
    prefix: String,
}
impl Server {
    pub fn start(ctx: &Run, path: &Path, pin: &str) -> Result<Self> {
        let (mut guard, line) = launch(ctx, path, pin)?;
        if line.is_empty() {
            let mut err = String::new();
            guard
                .0
                .stderr
                .take()
                .context("stderr")?
                .read_to_string(&mut err)?;
            bail!("通常起動に失敗 {err}");
        }
        let (host, token) = line
            .trim_end()
            .strip_prefix("http://")
            .and_then(|s| s.split_once("/desk/"))
            .context("管理画面の起動応答")?;
        let port: u16 = host
            .strip_prefix("127.0.0.1:")
            .context("loopback")?
            .parse()?;
        let id = uuid::Uuid::parse_str(token.strip_suffix('/').context("専用経路")?)?;
        ensure!(
            port != 0 && id.get_version_num() == 4 && format!("{id}/") == token,
            "管理用経路"
        );
        let listeners = fixture::listeners()?;
        ensure!(
            listeners == [format!("0100007F:{port:04X}")],
            "127.0.0.1 限定の待受"
        );
        Ok(Self {
            guard,
            host: host.into(),
            prefix: format!("/desk/{token}"),
        })
    }
    pub fn url(&self) -> String {
        format!("http://{}{}", self.host, self.prefix)
    }
    pub fn stop(mut self) -> Result<(String, V)> {
        let status = children::stop(&mut self.guard.0, false)?;
        ensure!(
            status["sent"] == json!([15]) && TcpStream::connect(&self.host).is_err(),
            "通常サーバー停止"
        );
        fixture::quiet()?;
        Ok((
            self.prefix.clone(),
            json!({"process":status,"listener_closed":true}),
        ))
    }
    fn request(&self, method: &str, host: &str, path: &str) -> Result<(u16, String, Vec<u8>)> {
        let mut stream = TcpStream::connect(&self.host)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )?;
        let mut raw = String::new();
        stream.take(10 * 1024 * 1024).read_to_string(&mut raw)?;
        let (headers, body) = raw.split_once("\r\n\r\n").context("HTTP 応答")?;
        let status = headers
            .split_whitespace()
            .nth(1)
            .context("HTTP 状態")?
            .parse::<u16>()?;
        ensure!(!raw.contains(&self.prefix), "応答の管理 URL");
        if status >= 400 {
            ensure!(
                !body.contains("core_postcard_hex")
                    && !body.contains("derived_branch")
                    && !body.contains("input_digest")
                    && !body.contains("workspace-observer.v1"),
                "拒否応答に原文"
            );
        }
        Ok((
            status,
            headers.to_ascii_lowercase(),
            body.as_bytes().to_vec(),
        ))
    }
    pub fn http(&self, ctx: &Run, old: Option<&str>, files: &BTreeMap<String, &[u8]>) -> Result<V> {
        let mut results = vec![];
        let mut reject =
            |route: &str, name: &str, method: &str, host: &str, path: &str| -> Result<()> {
                let (status, _, _) = self.request(method, host, path)?;
                ensure!(
                    (400..500).contains(&status),
                    "拒否されていません {name} {route} {status}"
                );
                results.push(json!({"route":route,"case":name,"method":method,"status":status}));
                Ok(())
            };
        let mut positive = json!({});
        for route in ["", "screen.css"]
            .into_iter()
            .chain(files.keys().map(String::as_str))
        {
            ctx.time_check()?;
            let path = format!("{}{route}", self.prefix);
            reject(route, "no auth", "GET", &self.host, &format!("/{route}"))?;
            reject(
                route,
                "wrong auth",
                "GET",
                &self.host,
                &format!("/desk/wrong/{route}"),
            )?;
            reject(route, "host", "GET", "localhost", &path)?;
            if let Some(previous) = old {
                ensure!(previous != self.prefix, "旧 URL の再発行");
                reject(
                    route,
                    "old auth",
                    "GET",
                    &self.host,
                    &format!("{previous}{route}"),
                )?;
            }
            for method in ["HEAD", "POST", "PUT", "DELETE", "PATCH"] {
                reject(route, "method", method, &self.host, &path)?;
            }
            reject(
                route,
                "extra",
                "GET",
                &self.host,
                &format!("{path}?extra=1"),
            )?;
            let (status, headers, body) = self.request("GET", &self.host, &path)?;
            ensure!(
                status == 200
                    && [
                        "cache-control: no-store",
                        "referrer-policy: no-referrer",
                        "x-content-type-options: nosniff",
                        "default-src 'none'",
                        "style-src 'self'",
                        "form-action 'self'",
                        "script-src 'none'",
                        "frame-ancestors 'none'",
                        "base-uri 'none'"
                    ]
                    .iter()
                    .all(|h| headers.contains(h)),
                "応答と保護ヘッダー {route}"
            );
            if let Some(expected) = files.get(route) {
                ensure!(
                    headers.contains("content-type: application/json")
                        && headers.contains(&format!(
                            "content-disposition: attachment; filename=\"{}\"",
                            route.to_ascii_lowercase()
                        )),
                    "添付ヘッダー {route}"
                );
                ensure!(
                    body == *expected && identify(&body) == identify(expected),
                    "HTTP 原本 {route}"
                );
            } else {
                ensure!(!body.is_empty(), "空の応答");
            }
            positive[route] =
                json!({"status":status,"identity":identify(&body),"headers_checked":true});
        }
        let query = "?page=time&rev=1&profile=OnePass&pass=1&focus=body";
        for bad in [
            query.replace("rev=1", "rev=0"),
            query.replace("rev=1", "rev=17"),
            query.replace("rev=1", "rev=7"),
            query.replace("rev=1", "rev=01"),
            query.replace("rev=1", "rev=-1"),
            query.replace("rev=1", "rev=18446744073709551616"),
            query.replace("pass=1", "pass=3"),
            query.replace("OnePass", "other"),
            query.replace("focus=body", "focus=other"),
            query.replace("page=time", "page=unknown"),
            format!("{query}&rev=1"),
            format!("{query}&focus=body"),
            format!("{query}&branch=other"),
            format!("{query}&db=other"),
            format!("{query}&raw=unknown.json"),
            format!("{query}&raw=target-1-state.json&raw=target-1-state.json"),
            format!("{query}&raw=target-1-state.json&find=scene.a"),
            "?page=time".into(),
            "unknown.json".into(),
            "target-7-state.json".into(),
            "session.json?raw=session.json".into(),
            "screen.css?rev=1".into(),
        ] {
            reject(
                &bad,
                "invalid selection",
                "GET",
                &self.host,
                &format!("{}{bad}", self.prefix),
            )?;
        }
        if files.len() == 39 {
            for bad in [
                "target-3-state.json",
                "target-3-receipt.json",
                "TwoPass-4-frame.json",
            ] {
                reject(
                    bad,
                    "outside prefix",
                    "GET",
                    &self.host,
                    &format!("{}{bad}", self.prefix),
                )?;
            }
        }
        Ok(json!({"checked":positive,"rejected":results}))
    }
}

struct Refusals<'a> {
    ctx: &'a Run,
    dir: PathBuf,
    events: fs::File,
    cases: Vec<V>,
}
impl Refusals<'_> {
    fn reject(&mut self, name: &str, bytes: &[u8], pin: &str) -> Result<()> {
        let path = self.dir.join(format!("{name}.json"));
        put(&path, bytes)?;
        if name == "permissions" {
            fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640))?;
        }
        let (mut guard, line) = launch(self.ctx, &path, pin)?;
        ensure!(line.is_empty(), "拒否時に URL 発行 {name}");
        let status = guard.0.wait()?;
        let mut err = String::new();
        guard
            .0
            .stderr
            .take()
            .context("stderr")?
            .read_to_string(&mut err)?;
        ensure!(
            status.code() == Some(1)
                && !err.trim().is_empty()
                && !err.contains("://")
                && !err.contains("/desk/"),
            "想定外の拒否 {name}"
        );
        fixture::quiet()?;
        let result = json!({"case":name,"input":identify(bytes),"pin":pin,"exit":status.code(),"reason":err.trim(),"no_stdout":true,"no_listener":true});
        writeln!(self.events, "{result}")?;
        self.cases.push(result);
        Ok(())
    }
    fn fresh(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        self.reject(name, bytes, &sha(bytes))
    }
    fn structured(&mut self, name: &str, doc: &V) -> Result<()> {
        let mut bytes = serde_json::to_vec(doc)?;
        bytes.push(b'\n');
        self.fresh(name, &bytes)
    }
}

fn replace(raw: &mut V, bytes: &[u8]) -> Result<()> {
    ensure!(raw["sha256"] != sha(bytes), "無変化の改変");
    raw["bytes"] = json!(bytes.len());
    raw["sha256"] = json!(sha(bytes));
    raw["text"] = json!(std::str::from_utf8(bytes)?);
    Ok(())
}
fn mutate(doc: &V, path: &str, new: V) -> Result<V> {
    let mut copy = doc.clone();
    let old = copy
        .pointer_mut(path)
        .with_context(|| format!("変更先 {path}"))?;
    ensure!(*old != new, "無変化の対照 {path}");
    *old = new;
    Ok(copy)
}
// Update nested byte metadata and the entire H(frame) chain so that the
// remaining contradiction is semantic rather than a stale SHA-256.
fn alter_frame(doc: &V, rev: usize, path: &str, new: V) -> Result<V> {
    let mut changed = doc.clone();
    let rows = changed["profiles"][1]["frames"]
        .as_array_mut()
        .context("派生")?;
    let mut parent = None;
    for row in rows.iter_mut().skip(rev - 1) {
        let frame = value(&row["state"])?;
        let modified = if let Some(hash) = parent {
            mutate(&frame, "/parent", hash)?
        } else {
            mutate(&frame, path, new.clone())?
        };
        replace(&mut row["state"], &serde_json::to_vec(&modified)?)?;
        let digest = json!(h(&modified));
        row["verify"]["final_digest"] = digest.clone();
        parent = Some(digest);
    }
    ensure!(parent.is_some(), "改変版");
    Ok(changed)
}
fn alter_report(doc: &V, path: &str, new: V) -> Result<V> {
    let mut changed = doc.clone();
    let raw = &mut changed["profiles"][1]["frames"][2]["report"];
    let mut report = mutate(&value(raw)?, path, new)?;
    let key = h(&json!([
        report["source_state"],
        report["source_workspace_id"],
        report["source_self_model_id"],
        report["items"],
        report["selected_memory_evidence_ids"]
    ]));
    let id = json!(format!("view.{key}"));
    raw["id"] = id.clone();
    report["verbal_report_view_id"] = id;
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    bytes.push(b'\n');
    replace(raw, &bytes)?;
    Ok(changed)
}

// Preserve the original struct field order and every other byte. Neither
// the last revision's predecessor nor any report item depends on this
// spelling. A correct observer must still reconcile the source ledger.
fn erase_credit(doc: &V) -> Result<V> {
    let mut changed = doc.clone();
    let row = &mut changed["profiles"][1]["frames"][4];
    let old = strv(&row["state"]["text"])?;
    let key = r#""new_source_credits":1"#;
    ensure!(old.matches(key).count() == 1, "最終版の新規信用");
    let text = old.replace(key, r#""new_source_credits":0"#);
    let modified = parse(text.as_bytes())?;
    ensure!(
        modified == mutate(&value(&row["state"])?, "/new_source_credits", json!(0))?,
        "単一フィールド以外の変更"
    );
    row["verify"]["final_digest"] = json!(h(&modified));
    replace(&mut row["state"], text.as_bytes())?;
    Ok(changed)
}

pub fn negatives(ctx: &Run, dir: &Path, good: &[u8], b: &V) -> Result<V> {
    let doc = parse(good)?;
    let dir = dir.join("rejected");
    mkdir(&dir)?;
    let mut tests = Refusals {
        ctx,
        events: create(&dir.join("events.jsonl"))?,
        dir,
        cases: vec![],
    };
    tests.reject("wrong-pin", good, &"0".repeat(64))?;
    tests.fresh("permissions", good)?;
    tests.fresh("truncated", &good[..good.len() / 2])?;
    tests.fresh("trailing", &[good, b"{}"].concat())?;
    tests.fresh("invalid-utf8", &[0xff])?;
    let mut oversized = good.to_vec();
    oversized.resize(8 * 1024 * 1024 + 1, b' ');
    tests.fresh("oversize", &oversized)?;
    let string = std::str::from_utf8(good)?;
    tests.fresh(
        "duplicate",
        string.replacen('{', r#"{"thr\u006fugh":5,"#, 1).as_bytes(),
    )?;
    tests.fresh(
        "nonfinite",
        string
            .replacen("\"through\":5", "\"through\":1e9999", 1)
            .as_bytes(),
    )?;
    for (name, path, v) in [
        ("format", "/format", json!("other")),
        ("qualification", "/qualification", json!("qualified")),
        ("scope", "/histories/0/agent", json!("other")),
        ("through", "/through", json!(17)),
        ("calibration", "/calibration/fit/delta", json!(1)),
        ("missing", "/profiles/0/frames", json!([])),
        ("mixed", "/profiles/1", b["profiles"][1].clone()),
        (
            "order",
            "/histories/0/frames/0",
            doc["histories"][0]["frames"][1].clone(),
        ),
        (
            "intent",
            "/histories/0/frames/1/outbox/0",
            doc["histories"][0]["frames"][3]["outbox"][0].clone(),
        ),
        (
            "result",
            "/histories/0/frames/2/inputs/0",
            doc["histories"][0]["frames"][4]["inputs"][0].clone(),
        ),
        (
            "world",
            "/histories/0/frames/2/settlement/world",
            doc["histories"][0]["frames"][4]["settlement"]["world"].clone(),
        ),
    ] {
        tests.structured(name, &mutate(&doc, path, v)?)?;
    }
    let mut extra = doc.clone();
    extra["extra"] = json!(true);
    tests.structured("extra", &extra)?;
    tests.structured("semantic-credit-only", &erase_credit(&doc)?)?;
    let frame = value(&doc["profiles"][1]["frames"][3]["state"])?;
    let usage = &frame["passes"][1]["uses"];
    for (name, path, v) in [
        ("parent", "/parent", json!("0".repeat(64))),
        ("wrong-pass", "/passes/1/index", json!(1)),
        ("pass-clock", "/passes/1/sim_ms", json!(30000)),
        (
            "too-many-slots",
            "/passes/1/slots",
            json!(vec![frame["passes"][1]["slots"][0].clone(); 17]),
        ),
        ("no-blob", "/blobs", json!({})),
        (
            "availability",
            "/passes/1/slots/2/available_to",
            json!(["action"]),
        ),
        ("use-order", "/passes/1/uses/2/input_slots", json!([2, 0])),
        ("local", "/passes/1/uses/1/local_refs", json!([])),
        (
            "output",
            "/passes/1/uses/2/output_ref",
            usage[3]["output_ref"].clone(),
        ),
        ("credit", "/new_source_credits", json!(1)),
        (
            "issued",
            "/pending/issued/forecasts/2/predicted_energy",
            json!(898),
        ),
        ("error", "/feedback/2/error", V::Null),
        ("observation", "/feedback/2/observation_energy", json!(898)),
        (
            "forecast-revision",
            "/feedback/2/forecast_revision",
            json!(4),
        ),
    ] {
        tests.structured(name, &alter_frame(&doc, 4, path, v)?)?;
    }
    let mut slots = frame["passes"][1]["slots"].clone();
    slots[0]["extra"] = json!(true);
    tests.structured(
        "unknown-slot-field",
        &alter_frame(&doc, 4, "/passes/1/slots", slots)?,
    )?;
    for (name, path, v) in [
        ("view-writer", "/source_state/writer_epoch", json!(1)),
        (
            "view-evidence",
            "/items/1/memory_evidence_ids/0",
            json!("result.b"),
        ),
        ("view-estimate", "/items/0/estimate", json!(900)),
        ("view-time", "/created_sim_time_ms", json!(60000)),
    ] {
        tests.structured(name, &alter_report(&doc, path, v)?)?;
    }
    for (name, raw) in [
        (
            "inner-duplicate",
            br#"{"energy":900,"energy":900,"sequence":0}"#.as_slice(),
        ),
        (
            "inner-overflow",
            br#"{"energy":1e9999,"sequence":0}"#.as_slice(),
        ),
        (
            "inner-excess",
            br#"{"energy":900,"sequence":0}{}"#.as_slice(),
        ),
    ] {
        let mut changed = doc.clone();
        replace(
            &mut changed["histories"][0]["frames"][1]["inputs"][0]["payload"],
            raw,
        )?;
        tests.structured(name, &changed)?;
    }
    println!("AC3 {} launch refusals", tests.cases.len());
    Ok(json!(tests.cases))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semantic_control_repairs_the_chain_but_preserves_original() -> Result<()> {
        let first = json!({"parent":null,"new_source_credits":0});
        let next = json!({"parent":h(&first)});
        let row = |frame: &V| json!({"state":{"text":frame.to_string(),"bytes":frame.to_string().len(),"sha256":h(frame)},"verify":{"final_digest":h(frame)}});
        let doc = json!({"profiles":[{},{"frames":[row(&first),row(&next)]}]});
        let changed = alter_frame(&doc, 1, "/new_source_credits", json!(1))?;
        let frames = &changed["profiles"][1]["frames"];
        assert_eq!(value(&frames[0]["state"])?["new_source_credits"], 1);
        assert_eq!(
            value(&frames[1]["state"])?["parent"],
            frames[0]["verify"]["final_digest"]
        );
        for f in arr(frames)? {
            assert_eq!(
                f["state"]["sha256"],
                sha(strv(&f["state"]["text"])?.as_bytes())
            );
            assert_eq!(f["verify"]["final_digest"], h(&value(&f["state"])?));
        }
        assert_eq!(value(&doc["profiles"][1]["frames"][0]["state"])?, first);
        assert!(alter_frame(&doc, 1, "/new_source_credits", json!(0)).is_err());
        assert!(alter_frame(&doc, 3, "/parent", V::Null).is_err());
        Ok(())
    }
}
