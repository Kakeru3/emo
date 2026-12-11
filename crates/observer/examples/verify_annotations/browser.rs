use crate::fixture::{self, Process};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::Path,
    process::Command,
    thread,
    time::Duration,
};
use ureq::Agent;

pub fn client() -> Agent {
    Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(45)))
        .http_status_as_error(false)
        .build()
        .into()
}
pub struct Browser {
    _driver: Process,
    http: Agent,
    session: String,
    pub version: String,
}
fn call(http: &Agent, method: &str, url: &str, body: Option<Value>) -> Result<Value> {
    let mut response = match method {
        "GET" => http.get(url).call()?,
        "DELETE" => http.delete(url).call()?,
        "POST" => http
            .post(url)
            .header("Content-Type", "application/json")
            .send(body.unwrap_or(Value::Null).to_string())?,
        _ => anyhow::bail!("unknown WebDriver method {method}"),
    };
    let status = response.status();
    let raw: Value = serde_json::from_str(&response.body_mut().read_to_string()?)?;
    ensure!(
        status.is_success() && raw["value"].get("error").is_none(),
        "Firefox {method}: {status}, {raw}"
    );
    Ok(raw["value"].clone())
}
impl Browser {
    pub fn start(out: &Path) -> Result<Self> {
        Self::start_with_downloads(out, None)
    }
    pub fn start_with_downloads(out: &Path, downloads: Option<&Path>) -> Result<Self> {
        let port = fixture::port()?;
        let profiles = out.join("profiles");
        fs::create_dir(&profiles)?;
        let log = File::create(out.join("gecko.log"))?;
        let driver = Process::start(
            Command::new("geckodriver")
                .args([
                    "--port",
                    &port.to_string(),
                    "--host",
                    "127.0.0.1",
                    "--profile-root",
                ])
                .arg(profiles)
                .stdout(log.try_clone()?)
                .stderr(log),
        )?;
        let base = format!("http://127.0.0.1:{port}");
        let http = client();
        for _ in 0..100 {
            if call(&http, "GET", &format!("{base}/status"), None).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let mut prefs = json!({"browser.shell.checkDefaultBrowser":false});
        if let Some(dir) = downloads {
            fs::create_dir(dir)?;
            prefs["browser.download.folderList"] = 2.into();
            prefs["browser.download.dir"] = dir.display().to_string().into();
            prefs["browser.download.useDownloadDir"] = true.into();
            prefs["browser.helperApps.neverAsk.saveToDisk"] = "application/json".into();
            prefs["browser.download.always_ask_before_handling_new_types"] = false.into();
        }
        let opened = call(
            &http,
            "POST",
            &format!("{base}/session"),
            Some(
                json!({"capabilities":{"alwaysMatch":{"browserName":"firefox","moz:firefoxOptions":{"binary":fixture::executable("firefox")?,"args":["-headless"],"prefs":prefs}}}}),
            ),
        )?;
        let id = opened["sessionId"]
            .as_str()
            .context("missing Firefox session")?;
        Ok(Self {
            _driver: driver,
            http,
            session: format!("{base}/session/{id}"),
            version: opened["capabilities"]["browserVersion"]
                .as_str()
                .context("missing Firefox version")?
                .into(),
        })
    }
    pub fn cmd(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        call(&self.http, method, &format!("{}{path}", self.session), body)
    }
    pub fn go(&self, url: &str) -> Result<()> {
        self.cmd("POST", "/url", Some(json!({"url":url})))?;
        Ok(())
    }
    pub fn element(&self, css: &str) -> Result<String> {
        let r = self.cmd(
            "POST",
            "/element",
            Some(json!({"using":"css selector","value":css})),
        )?;
        Ok(r["element-6066-11e4-a52e-4f735466cecf"]
            .as_str()
            .context("missing WebDriver element")?
            .into())
    }
    pub fn text(&self, css: &str) -> Result<String> {
        let el = self.element(css)?;
        Ok(self
            .cmd("GET", &format!("/element/{el}/text"), None)?
            .as_str()
            .context("missing DOM text")?
            .into())
    }
    pub fn submit(
        &self,
        label: &str,
        explanation: &str,
        confidence: &str,
        supersedes: &str,
    ) -> Result<()> {
        for (name, text) in [
            ("label", label),
            ("explanation", explanation),
            ("confidence", confidence),
            ("supersedes", supersedes),
        ] {
            if text.is_empty() {
                continue;
            }
            let id = self.element(&format!("[name={name}]"))?;
            self.cmd(
                "POST",
                &format!("/element/{id}/value"),
                Some(json!({"text":text})),
            )?;
        }
        let submit = self.element("form.note-entry button")?;
        self.cmd("POST", &format!("/element/{submit}/click"), Some(json!({})))?;
        Ok(())
    }
    pub fn screenshot(&self, path: &Path) -> Result<()> {
        let data = self.cmd("GET", "/screenshot", None)?;
        fs::write(
            path,
            STANDARD.decode(data.as_str().context("missing screenshot")?)?,
        )?;
        Ok(())
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.cmd("DELETE", "", None);
    }
}
