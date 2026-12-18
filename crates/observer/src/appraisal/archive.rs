//! Trust the operator's checkout and its adjacent executables. Compare all
//! bytes (including final LF) before exposing any derived view or attachment.
use super::selection::READS;
use anyhow::{Context, Result, ensure};
use axum::body::Bytes;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
};

#[path = "validate.rs"]
mod validate;
pub(crate) use validate::hex as digest_hex;

const LIMIT: u64 = 2 * 1024 * 1024;
const JOURNAL_SHA: &str = "81487315472de6b818ee2cce675b8491ce7a4910e159c30e75b4087f26969f5a";
const CLOCKS: [(usize, usize, usize); 8] = [
    (2, 200, 100),
    (2, 400, 200),
    (2, 600, 300),
    (5, 800, 400),
    (6, 950, 500),
    (7, 1100, 600),
    (8, 1300, 700),
    (6, 1001, 600),
];

pub struct Original {
    pub name: String,
    pub bytes: Bytes,
    pub hash: String,
    pub value: Value,
}
pub struct Archive {
    // [T08z, journal, replay A..G, replay X] in READS order
    pub files: Vec<Original>,
}
pub fn sha(bytes: &[u8]) -> String {
    emo_contracts::sha256(bytes)["sha256:".len()..].into()
}
fn bounded(source: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    source.take(limit + 1).read_to_end(&mut buf)?;
    ensure!(
        buf.len() as u64 <= limit,
        "資料のサイズが上限を超えています"
    );
    Ok(buf)
}
fn capture(cmd: &mut Command, limit: u64) -> Result<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("同じビルド先に例と commitments が必要です")?;
    let bytes = bounded(child.stdout.take().expect("piped"), limit);
    if bytes.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let bytes = bytes?;
    ensure!(status.success(), "合成例または約束の再生に失敗しました");
    Ok(bytes)
}
impl Original {
    fn parse(name: String, buf: Vec<u8>, pin: Option<&str>) -> Result<Self> {
        let hash = sha(&buf);
        ensure!(
            pin.is_none_or(|s| s == hash),
            "資料の SHA-256 が一致しません"
        );
        let value = emo_contracts::parse_bounded_json(&buf)
            .map_err(|_| anyhow::anyhow!("厳格な JSON として読めません"))?;
        Ok(Self {
            name,
            bytes: buf.into(),
            hash,
            value,
        })
    }
}
fn read_source(path: &Path, pin: &str) -> Result<Original> {
    let absolute = std::path::absolute(path)?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == fs::metadata("/proc/self")?.uid()
            && absolute.as_os_str() == path.canonicalize()?.as_os_str(),
        "本人が所有する通常ファイルの実パスを指定してください"
    );
    let file = File::open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && opened.dev() == metadata.dev() && opened.ino() == metadata.ino(),
        "資料の取り替えを検出しました"
    );
    Original::parse("appraisal.json".into(), bounded(file, LIMIT)?, Some(pin))
}
pub fn delivery(doc: &Value, i: usize) -> &Value {
    let d = &doc["delivery"];
    if i == 7 {
        &d["separate_overdue_read"]
    } else {
        &d["rows"][i]
    }
}
impl Archive {
    pub fn load(path: &Path, pin: &str) -> Result<Self> {
        let source = read_source(path, pin)?;
        validate::header(&source.value)?;
        let journal =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../commitments/examples/delivery.json");
        let read = || bounded(File::open(&journal)?, 4 * LIMIT);
        let original = Original::parse("delivery.json".into(), read()?, Some(JOURNAL_SHA))?;
        let bin = std::env::current_exe()?
            .parent()
            .context("実行物の配置")?
            .to_owned();
        let fresh = capture(
            &mut Command::new(bin.join("examples/target_appraisal")),
            LIMIT,
        )?;
        ensure!(
            fresh == source.bytes,
            "同じ実行物から再生した合成例と一致しません"
        );
        validate::synthetic(&source.value).context("評価と根拠の対応")?;
        let mut files = vec![source, original];
        for (i, (rev, world, ai)) in CLOCKS.into_iter().enumerate() {
            let raw = capture(
                Command::new(bin.join("commitments"))
                    .arg("replay")
                    .arg(&journal)
                    .args([rev.to_string(), world.to_string(), ai.to_string()]),
                4 * LIMIT,
            )?;
            let view = Original::parse(format!("replay-{}.json", READS[i]), raw, None)?;
            validate::promise(&files[0].value, &files[1].value, &view.value, i)
                .with_context(|| format!("約束 {} の読取と根拠の対応", READS[i]))?;
            files.push(view);
        }
        ensure!(read()? == files[1].bytes, "約束の原本が変更されています");
        Ok(Self { files })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_ambiguous_json_and_bad_pins() {
        for bytes in [
            b"{\"k\":{\"x\":0,\"\\u0078\":1}}".as_slice(),
            b"{} {}",
            b"1e999",
            b"NaN",
            b"\xff",
            b"{",
        ] {
            assert!(Original::parse("test".into(), bytes.to_vec(), Some(&sha(bytes))).is_err());
        }
        for pin in [sha(b"{}"), sha(b"{}\n").to_uppercase()] {
            assert!(Original::parse("test".into(), b"{}\n".to_vec(), Some(&pin)).is_err());
        }
    }
    #[test]
    fn read_to_limit_and_one_byte_only() {
        let mut input = b"abcdef".as_slice();
        assert!(bounded(&mut input, 3).is_err());
        assert_eq!(bounded(input, 2).unwrap(), b"ef");
    }
    #[test]
    fn separate_read_never_appended() {
        let v = serde_json::json!({"delivery":{"rows":[1,2,3,4,5,"F","G","wrong"],"separate_overdue_read":"X"}});
        assert_eq!(delivery(&v, 5), "F");
        assert_eq!(delivery(&v, 7), "X");
    }
}
