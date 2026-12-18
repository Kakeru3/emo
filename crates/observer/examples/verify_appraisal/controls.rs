//! Launch only the public CLI. Capture no authentication URL in evidence.
use super::{originals::*, *};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, Stdio},
};

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}
fn launch(bin: &Path, path: &Path, pin: &str) -> Result<(ChildGuard, String)> {
    let mut server = ChildGuard(
        Command::new(bin.join(APP))
            .arg("--source")
            .arg(path)
            .args(["--source-sha256", pin, "--port", "0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().context("標準出力")?).read_line(&mut line)?;
    Ok((server, line))
}
pub struct Server {
    process: ChildGuard,
    host: String,
    prefix: String,
}
impl Server {
    pub fn start(bin: &Path, path: &Path, pin: &str) -> Result<Self> {
        let (mut process, line) = launch(bin, path, pin)?;
        if line.is_empty() {
            let mut message = String::new();
            process
                .0
                .stderr
                .take()
                .context("標準エラー")?
                .read_to_string(&mut message)?;
            bail!("資料照合後の起動に失敗しました {message}");
        }
        let (host, token) = line
            .trim_end()
            .strip_prefix("http://")
            .and_then(|s| s.split_once("/desk/"))
            .context("起動応答")?;
        let port: u16 = host
            .strip_prefix("127.0.0.1:")
            .context("ループバック限定")?
            .parse()?;
        ensure!(
            port != 0
                && uuid::Uuid::parse_str(token.strip_suffix('/').context("専用経路")?)?
                    .get_version_num()
                    == 4,
            "専用経路"
        );
        Ok(Self {
            process,
            host: host.to_owned(),
            prefix: format!("/desk/{token}"),
        })
    }
    pub fn url(&self) -> String {
        format!("http://{}{}", self.host, self.prefix)
    }
    pub fn token(&self) -> &str {
        &self.prefix
    }
    pub fn stop(mut self) -> Result<()> {
        self.process.0.kill()?;
        self.process.0.wait()?;
        ensure!(
            TcpStream::connect(&self.host).is_err(),
            "待受が終了していません"
        );
        Ok(())
    }

    fn request(&self, method: &str, host: &str, path: &str) -> Result<(u16, String)> {
        let mut stream = TcpStream::connect(&self.host)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        let (headers, body) = response.split_once("\r\n\r\n").context("HTTP 応答")?;
        let status = headers
            .split_whitespace()
            .nth(1)
            .context("HTTP 状態")?
            .parse::<u16>()?;
        ensure!(!response.contains(&self.prefix), "認証経路の漏出");
        if status >= 400 {
            ensure!(
                !body.contains("target-appraisal")
                    && !body.contains("agent_id")
                    && !body.contains("pat")
                    && !body.contains("<html"),
                "拒否応答に本文が含まれます"
            );
        }
        Ok((status, headers.to_ascii_lowercase()))
    }
    pub fn http(&self, old: Option<&str>) -> Result<V> {
        let mut results = vec![];
        let mut reject = |name: &str, method: &str, host: &str, path: &str| -> Result<()> {
            let (status, _) = self.request(method, host, path)?;
            ensure!((400..500).contains(&status), "拒否されませんでした {name}");
            results.push(json!({"case":name,"status":status}));
            Ok(())
        };
        for route in [
            "",
            "screen.css",
            "appraisal.json",
            "delivery.json",
            "replay-X.json",
        ] {
            reject(
                &format!("unauthenticated {route}"),
                "GET",
                &self.host,
                &format!("/{route}"),
            )?;
            reject(
                &format!("wrong token {route}"),
                "GET",
                &self.host,
                &format!("/desk/wrong/{route}"),
            )?;
            reject(
                &format!("wrong host {route}"),
                "GET",
                "localhost",
                &format!("{}{route}", self.prefix),
            )?;
            if let Some(path) = old {
                ensure!(path != self.prefix, "旧認証経路の再発行");
                reject(
                    &format!("old token {route}"),
                    "GET",
                    &self.host,
                    &format!("{path}{route}"),
                )?;
            }
        }
        for method in ["HEAD", "POST", "PUT", "DELETE", "PATCH"] {
            reject(method, method, &self.host, &self.prefix)?;
        }
        let base = "?page=point&condition=uncalibrated&component=relevance&series=current&rev=";
        for bad in [
            "",
            "1",
            "16",
            "0",
            "-1",
            "02",
            "3&rev=3",
            "3&extra=1",
            "3&other=uncalibrated",
            "18446744073709551617",
            "%",
            "%zz",
            "2+",
            "3&",
        ] {
            reject(
                &format!("revision {bad}"),
                "GET",
                &self.host,
                &format!("{}{base}{bad}", self.prefix),
            )?;
        }
        for route in [
            "?page=point",
            "?page=point&condition=unknown&rev=3&component=relevance&series=fast",
            "?page=point&condition=uncalibrated&rev=2&component=bad&series=fast",
            "?page=point&condition=uncalibrated&rev=2&component=relevance&series=bad",
            "?page=compare&condition=uncalibrated&rev=3&component=relevance&series=fast",
            "?page=promise&left=A&right=",
            "?page=promise&left=B&right=C&at=3",
            "?page=promise&left=B&right=H",
            "?source=journal",
            "?command=replay",
            "appraisal.json?rev=13",
            "replay-F.json?other=X",
            "screen.css?rev=2",
            "replay-H.json",
            "../delivery.json",
            "%2e%2e/appraisal.json",
            "desk/",
            "journal",
            "other",
        ] {
            reject(route, "GET", &self.host, &format!("{}{route}", self.prefix))?;
        }
        let mut kinds = vec![];
        for route in [
            "",
            "screen.css",
            "appraisal.json",
            "delivery.json",
            "replay-X.json",
        ] {
            let (code, headers) =
                self.request("GET", &self.host, &format!("{}{route}", self.prefix))?;
            ensure!(
                code == 200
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
                    .all(|p| headers.contains(p)),
                "保護ヘッダー"
            );
            if route.ends_with(".json") {
                ensure!(
                    headers.contains("content-type: application/json")
                        && headers.contains(&format!(
                            "content-disposition: attachment; filename=\"{}\"",
                            route.to_ascii_lowercase()
                        )),
                    "保存応答"
                );
            }
            kinds.push(json!({"route":route,"status":code,"protected":true}));
        }
        Ok(json!({"rejected":results,"headers":kinds}))
    }
}

fn reject(bin: &Path, dir: &Path, name: &str, raw: &[u8], pin: &str, expected: &str) -> Result<V> {
    let source = dir.join(format!("{name}.json"));
    new_file(&source, raw)?;
    let (mut guard, line) = launch(bin, &source, pin)?;
    ensure!(line.is_empty(), "負例で URL を発行しました {name}");
    let result = guard.0.wait()?;
    let mut reason = String::new();
    guard
        .0
        .stderr
        .take()
        .context("標準エラー")?
        .read_to_string(&mut reason)?;
    ensure!(
        result.code() == Some(1) && reason.contains(expected),
        "想定外の拒否理由 {name} {reason}"
    );
    Ok(
        json!({"case":name,"input":identify(raw),"pin":pin,"exit":result.code(),"reason":reason.trim()}),
    )
}
pub fn mutated(bin: &Path, root: &Path, originals: &Originals) -> Result<V> {
    let folder = root.join("rejected");
    mkdir(&folder)?;
    let good = originals.source();
    let mut controls = vec![reject(
        bin,
        &folder,
        "wrong-pin",
        good,
        &"0".repeat(64),
        "SHA-256",
    )?];
    for (name, raw) in [
        ("truncated", good[..good.len() / 2].to_vec()),
        ("trailing", [good, b"{}"].concat()),
        ("duplicate", br#"{"x":{"a":0,"\u0061":1}}"#.to_vec()),
        ("overflow", b"{\"amount\":1e1000}".to_vec()),
        ("utf8", vec![0xff]),
    ] {
        controls.push(reject(bin, &folder, name, &raw, &sha(&raw), "JSON")?);
    }
    let large = vec![b' '; 2 * 1024 * 1024 + 1];
    controls.push(reject(
        bin,
        &folder,
        "too-large",
        &large,
        &sha(&large),
        "上限",
    )?);
    let doc = &originals.doc;
    // Every structured negative has an independently recomputed outer pin.
    for (name, path, value, reason) in [
        ("format", "/format", json!("wrong"), "資格"),
        (
            "qualification",
            "/qualification",
            json!("qualified"),
            "資格",
        ),
        ("target", "/scope/target_ref", json!("other"), "対象"),
        ("body", "/scope/body_ref", json!("other"), "身体"),
        ("scale-order", "/axes/1", json!("project"), "順序"),
        (
            "model",
            "/synthetic/uncalibrated/profile/predictor/model_sha256/0",
            json!(999),
            "合成例",
        ),
        (
            "method",
            "/synthetic/uncalibrated/profile/axes/0/composition",
            json!("nutrition"),
            "合成例",
        ),
        (
            "missing-row",
            "/synthetic/uncalibrated/rows",
            json!([]),
            "合成例",
        ),
        (
            "missing-input",
            "/synthetic/uncalibrated/rows/2/input",
            V::Null,
            "合成例",
        ),
        (
            "evidence",
            "/synthetic/uncalibrated/rows/11/input/observations/0/evidence_ref",
            json!("wrong"),
            "合成例",
        ),
        (
            "mask",
            "/synthetic/uncalibrated/rows/11/projection/current/input_missing_mask/recent_prediction_error",
            json!(false),
            "合成例",
        ),
        (
            "time",
            "/synthetic/uncalibrated/rows/11/input/at/time/ai_ms",
            json!(1100),
            "合成例",
        ),
        (
            "value",
            "/synthetic/uncalibrated/rows/11/projection/slow/values/relevance",
            json!(0),
            "合成例",
        ),
        (
            "mixed",
            "/synthetic/uncalibrated/rows/11/audit",
            doc["synthetic"]["calibration_assumed"]["rows"][11]["audit"].clone(),
            "合成例",
        ),
        (
            "resume",
            "/synthetic/uncalibrated/resumed_from/1/at/revision",
            json!(13),
            "合成例",
        ),
        (
            "mixed-read",
            "/delivery/rows/5",
            doc["delivery"]["separate_overdue_read"].clone(),
            "合成例",
        ),
        (
            "view-digest",
            "/delivery/rows/2/view_sha256",
            json!(originals.pin),
            "合成例",
        ),
        (
            "terms",
            "/delivery/rows/5/input/terms/deadline/due_ms",
            json!(1000),
            "合成例",
        ),
        (
            "choice",
            "/delivery/rows/5/decisions/0/terms/deadline/due_ms",
            json!(1400),
            "合成例",
        ),
        (
            "late-vote",
            "/delivery/rows/5/input/agreement/assents/2/receipt/revision",
            json!(6),
            "合成例",
        ),
    ] {
        let mut changed = doc.clone();
        let item = changed
            .pointer_mut(path)
            .context("負例の変更先がありません")?;
        ensure!(*item != value, "無変化の対照 {name}");
        *item = value;
        let mut raw = serde_json::to_vec(&changed)?;
        raw.push(b'\n');
        controls.push(reject(bin, &folder, name, &raw, &sha(&raw), reason)?);
    }
    let mut extra = doc.clone();
    extra["synthetic"]["uncalibrated"]["rows"][4]["input"]["extra"] = json!(true);
    let mut raw = serde_json::to_vec(&extra)?;
    raw.push(b'\n');
    controls.push(reject(
        bin,
        &folder,
        "unknown-nested",
        &raw,
        &sha(&raw),
        "合成例",
    )?);
    let mut swapped = doc.clone();
    swapped["synthetic"]["uncalibrated"]["rows"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    let mut raw = serde_json::to_vec(&swapped)?;
    raw.push(b'\n');
    controls.push(reject(
        bin,
        &folder,
        "row-swap",
        &raw,
        &sha(&raw),
        "合成例",
    )?);
    ensure!(
        good == [serde_json::to_vec(doc)?.as_slice(), b"\n"].concat(),
        "負例の再直列化に差異があります"
    );
    Ok(json!(controls))
}
