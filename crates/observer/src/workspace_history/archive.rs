//! Parse the trust boundary once. Names of attachments are assigned here,
//! never taken from a path, a database identifier, or a request.
use super::{derived, origins};
use anyhow::{Context, Result, ensure};
use axum::body::Bytes;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
};

const LIMIT: u64 = 8 * 1024 * 1024;
const RAW_LIMIT: usize = 1024 * 1024;
pub const PROFILES: [&str; 3] = ["OnePass", "TwoPass", "BlockRecall"];
pub const FORMAT: &str = "emo.workspace-reference.v1";
pub const SESSION: &str = "session.json";

pub struct Original {
    pub name: String,
    pub group: &'static str,
    pub rev: usize,
    pub kind: &'static str,
    pub id: String,
    pub hash: String,
    pub bytes: Bytes,
    pub value: Value,
}

pub type Files = BTreeMap<String, Original>;
pub struct Archive {
    pub through: usize,
    pub files: Files,
}

pub fn sha(bytes: &[u8]) -> String {
    emo_contracts::sha256(bytes)["sha256:".len()..].into()
}

// Matches workspace-core::hash on values with the current lockfile.
// Never use H(value) as a substitute for SHA-256 of the original bytes.
pub fn hash(v: &Value) -> String {
    sha(&serde_json::to_vec(v).expect("JSON value"))
}

pub fn fields(v: &Value, keys: &str) -> Result<()> {
    let obj = v.as_object().context("JSON オブジェクトが必要です")?;
    let mut keys = keys.split_ascii_whitespace();
    ensure!(
        obj.len() == keys.clone().count() && keys.all(|k| obj.contains_key(k)),
        "項目の不足または余剰です"
    );
    Ok(())
}

pub fn list(v: &Value, n: usize) -> Result<&[Value]> {
    let a = v.as_array().context("配列が必要です")?;
    ensure!(a.len() == n, "配列件数が一致しません");
    Ok(a)
}

pub fn text(v: &Value) -> Result<&str> {
    v.as_str().context("文字列が必要です")
}

pub fn counter(v: &Value) -> Result<u64> {
    v.as_u64()
        .filter(|x| (1..=9_007_199_254_740_991).contains(x))
        .context("正の安全な整数が必要です")
}

pub fn name(group: &str, rev: usize, kind: &str) -> String {
    format!("{group}-{rev}-{kind}.json")
}

fn strict(b: &[u8]) -> Result<Value> {
    emo_contracts::parse_bounded_json(b)
        .map_err(|_| anyhow::anyhow!("重複のない有限の UTF-8 JSON 一つが必要です"))
}

pub fn original(
    files: &mut Files,
    raw: &Value,
    group: &'static str,
    rev: usize,
    kind: &'static str,
    id: &str,
) -> Result<Value> {
    fields(raw, "kind id bytes sha256 text")?;
    let suffix = match kind {
        "source" => "state",
        "workspace" => "frame",
        "outbound" => "intent",
        "dispatch" => "receipt",
        "report" | "input" | "world" => kind,
        _ => unreachable!("fixed attachment kind"),
    };
    let bytes = text(&raw["text"])?.as_bytes();
    ensure!(
        bytes.len() <= RAW_LIMIT
            && raw["bytes"] == bytes.len()
            && raw["kind"] == kind
            && raw["id"] == id,
        "原文の長さ・種類・識別子が一致しません"
    );
    let digest = sha(bytes);
    ensure!(raw["sha256"] == digest, "原文の SHA-256 が一致しません");
    let value = strict(bytes)?;
    let key = name(group, rev, suffix);
    let file = Original {
        name: key.clone(),
        group,
        rev,
        kind,
        id: id.to_owned(),
        hash: digest,
        bytes: Bytes::copy_from_slice(bytes),
        value: value.clone(),
    };
    ensure!(files.insert(key, file).is_none(), "原文が重複しています");
    Ok(value)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let uid = fs::metadata("/proc/self")?.uid();
    let parent = path.parent().context("絶対パスが必要です")?;
    let dir = fs::symlink_metadata(parent)?;
    let m = fs::symlink_metadata(path)?;
    ensure!(
        path.is_absolute()
            && path.as_os_str() == path.canonicalize()?.as_os_str()
            && dir.is_dir()
            && dir.uid() == uid
            && dir.mode() & 0o7777 == 0o700
            && m.is_file()
            && m.uid() == uid
            && m.mode() & 0o7777 == 0o600
            && m.nlink() == 1
            && m.len() <= LIMIT,
        "本人所有の 0700 ディレクトリ直下にある 0600 の通常資料の実パスが必要です"
    );
    let f = File::open(path)?;
    let opened = f.metadata()?;
    ensure!(
        opened.dev() == m.dev()
            && opened.ino() == m.ino()
            && opened.mode() == m.mode()
            && opened.uid() == uid
            && opened.nlink() == 1,
        "資料が交換されました"
    );
    let mut bytes = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == m.len(), "資料の長さが変わりました");
    Ok(bytes)
}

impl Archive {
    pub fn load(path: &Path, pin: &str) -> Result<Self> {
        Self::verify(read(path)?, pin)
    }

    fn verify(bytes: Vec<u8>, pin: &str) -> Result<Self> {
        ensure!(
            bytes.len() as u64 <= LIMIT && sha(&bytes) == pin,
            "資料のサイズまたは別保管の SHA-256 が一致しません"
        );
        let doc = strict(&bytes)?;
        fields(
            &doc,
            "format mode qualification subjective_experience through calibration histories profiles",
        )?;
        ensure!(
            doc["format"] == "emo.workspace-observer.v1"
                && doc["mode"] == "REFERENCE_ONLY"
                && doc["qualification"] == "NOT_QUALIFIED"
                && doc["subjective_experience"] == "not_determined",
            "対象外の形式または資格です"
        );
        let through = counter(&doc["through"])? as usize;
        ensure!(through <= 16, "先頭から 16 版以内を指定してください");
        let mut files = Files::new();
        let source = origins::histories(&doc, through, &mut files)
            .context("原履歴または校正資料が不整合です")?;
        derived::profiles(&doc, &source, &mut files)
            .context("派生状態または限定投影が不整合です")?;
        files.insert(
            SESSION.to_owned(),
            Original {
                name: SESSION.to_owned(),
                group: "session",
                rev: through,
                kind: "session",
                id: "emo.workspace-observer.v1".into(),
                hash: pin.to_string(),
                bytes: bytes.into(),
                value: doc,
            },
        );
        Ok(Self { through, files })
    }

    pub fn doc(&self) -> &Value {
        &self.files[SESSION].value
    }
    pub fn origin(&self, rev: usize) -> &Value {
        &self.doc()["histories"][0]["frames"][rev - 1]
    }
    pub fn file(&self, group: &str, rev: usize, kind: &str) -> &Original {
        &self.files[&name(group, rev, kind)]
    }
    pub fn profile(&self, profile: &str) -> &Value {
        &self.doc()["profiles"][PROFILES
            .iter()
            .position(|&p| p == profile)
            .expect("checked profile")]
    }
    pub fn frame(&self, profile: &str, rev: usize) -> &Value {
        &self.file(profile, rev, "frame").value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn file_is_private_and_canonical() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("source");
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read(&path).unwrap(), b"{}");
        symlink(&path, dir.join("alias")).unwrap();
        assert!(read(&dir.join("alias")).is_err());
        assert!(read(&dir.join("./source")).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(read(&path).is_err());
    }

    #[test]
    fn strict_even_after_repinning_each_original() {
        for s in [r#"{"x":1,"\u0078":2}"#, "1e999", "{} []", "not JSON"] {
            let raw = json!({"kind":"source","id":"x","bytes":s.len(),"sha256":sha(s.as_bytes()),"text":s});
            assert!(original(&mut Files::new(), &raw, "target", 1, "source", "x").is_err());
            assert!(Archive::verify(s.as_bytes().into(), &sha(s.as_bytes())).is_err());
        }
        for raw in [
            json!({"kind":"source","id":"x","bytes":2,"sha256":sha(b"{}"),"text":"{}","extra":0}),
            json!({"kind":"source","id":"x","bytes":2,"sha256":sha(b"[]"),"text":"{}"}),
            json!({"kind":"world","id":"x","bytes":2,"sha256":sha(b"{}"),"text":"{}"}),
        ] {
            assert!(original(&mut Files::new(), &raw, "target", 1, "source", "x").is_err());
        }
        let large = " ".repeat(RAW_LIMIT) + "{}";
        let raw = json!({"kind":"source","id":"x","bytes":large.len(),"sha256":sha(large.as_bytes()),"text":large});
        assert!(original(&mut Files::new(), &raw, "target", 1, "source", "x").is_err());
        assert!(strict(&[0xff]).is_err());
    }
}
