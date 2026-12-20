//! The supervisor has no model and never opens a world. Its comparison
//! inputs arrive independently, through each worker's final receipt.
use super::*;
use cohort::{GENERATION, SOFTWARE, evidence::Archive};
use storage::{digest, exact, private, read};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Anchor {
    pub directory: String,
    pub tail: String,
}

impl Anchor {
    pub fn from_archive(archive: &Archive) -> Result<Self> {
        archive.check()?;
        Ok(Self {
            directory: archive
                .root()
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("archive path")?
                .into(),
            tail: archive.tail().ok_or("empty archive")?.into(),
        })
    }
    fn path(&self, dir: &Path) -> Result<PathBuf> {
        if !self.directory.starts_with("verify-cohort-")
            || !self
                .directory
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            || !digest(&self.tail)
        {
            return Err("archive location or terminal receipt".into());
        }
        Ok(dir.join(&self.directory))
    }
}

pub(super) fn link(journal: &Journal) -> Result<Value> {
    Ok(
        json!({"id":FORMAT,"run":journal.run(),"registration":journal.registration(),
        "direct":journal.receipt("direct-open")?}),
    )
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    id: String,
    generation: String,
    version: u8,
    purpose: String,
    run: String,
    usage: Value,
    utc_ns: u64,
    elapsed_ns: u64,
    record: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    id: String,
    generation: String,
    version: u8,
    purpose: String,
    run: String,
    order: usize,
    length: usize,
    sha256: String,
    content: String,
    previous_receipt: Option<String>,
}

fn archive_order() -> Vec<&'static str> {
    let mut order = vec!["link", "fit-open"];
    order.extend(std::iter::repeat_n("fit-input", 200));
    order.extend(["fit-step", "frozen", "teachers", "forecast-open"]);
    for tick in 1..=1212 {
        order.push("normal");
        if (1191..=1202).contains(&tick) {
            order.extend(["issued", "outcome"]);
        }
        if tick == 1197 {
            order.push("anchor");
        }
    }
    order.extend(["observed", "replay-open"]);
    order.extend(["reversed"; 5]);
    order.extend(["compared", "forecast-checked", "learned"]);
    order
}

fn checked_record(
    root: &Path,
    name: &str,
    expected: Option<String>,
) -> Result<(Receipt, Body, u64)> {
    let raw = read(&root.join("receipts").join(name), MIB)?;
    if expected != Some(sha(&raw)) {
        return Err("archive receipt chain".into());
    }
    let receipt: Receipt = decode(&raw)?;
    let bytes = Pin {
        length: receipt.length as u64,
        sha256: receipt.sha256.clone(),
    }
    .load(&root.join("records").join(name), MIB)?;
    let size = (bytes.len().next_multiple_of(4096) + raw.len().next_multiple_of(4096)) as u64;
    let body: Body = decode(&bytes)?;
    if receipt.content != hash(&body.record)?
        || receipt.run != body.run
        || receipt.id != name
        || body.id != name
    {
        return Err("archive content, actor or name".into());
    }
    Ok((receipt, body, size))
}

// Validate backwards, authenticating a receipt before following its
// predecessor. No hash obtained from an unverified file is a trust root.
pub(super) fn archive(direct: &Path, anchor: &Anchor, pid: u32, link: &Value) -> Result<Value> {
    let root = anchor.path(direct)?;
    private(&root)?;
    exact(&root, ["records", "receipts"])?;
    let bodies = root.join("records");
    let receipts = root.join("receipts");
    let names: Vec<_> = archive_order()
        .into_iter()
        .enumerate()
        .map(|(i, label)| format!("{i:06}-{label}.json"))
        .collect();
    exact(&bodies, &names)?;
    exact(&receipts, &names)?;
    let mut next = Some(anchor.tail.clone());
    let mut size = 0u64;
    let mut internal = None;
    let mut last_elapsed = u64::MAX;
    for (i, name) in names.iter().enumerate().rev() {
        let (r, b, used) = checked_record(&root, name, next)?;
        size += used;
        if size > 480 * MIB {
            return Err("archive cap".into());
        }
        if r.order != i
            || b.generation != GENERATION
            || r.generation != GENERATION
            || b.purpose != SOFTWARE
            || r.purpose != "external_receipt"
            || r.version != 1
            || b.version != 1
            || internal.get_or_insert_with(|| b.run.clone()).as_str() != b.run.as_str()
            || !b.run.starts_with(&format!("verify-{pid}-"))
            || b.elapsed_ns > last_elapsed
            || b.utc_ns == 0
            || !b.usage.is_object()
            || i == 0 && (b.record != *link || b.usage != json!(Usage::default()))
            || i == names.len() - 1 && b.usage != json!(journal::direct_usage())
        {
            return Err(format!("archive record {name}"));
        }
        next = r.previous_receipt;
        last_elapsed = b.elapsed_ns;
    }
    if next.is_some() {
        return Err("archive prefix".into());
    }
    Ok(json!({"internal":internal,"count":names.len(),"rounded_bytes":size,"anchor":anchor}))
}

fn series(v: &Value, n: usize) -> Result<()> {
    let entries = v.as_array().ok_or("missing digest series")?;
    if entries.len() != n || !entries.iter().all(|s| s.as_str().is_some_and(digest)) {
        return Err("digest count or encoding".into());
    }
    Ok(())
}

pub(super) fn comparison(report: &Value) -> Result<()> {
    series(&report["normal"], 1212)?;
    series(&report["pairs"], 12)?;
    let changed = report["counts"]["changed"].as_u64().ok_or("change count")?;
    let expected = json!({"normal":1212,"groups":[1212,121,2],"pending":[2,12],"pairs":12,
        "transition":49152,"raw":720,"parent":720,"features":49536,"h0":720,"h1":720,
        "retained":[672,672],"changed":changed,"clocks":[[0,0,0,0],[1,1,1,1]]});
    if !(1..=48).contains(&changed)
        || report["counts"] != expected
        || report.as_object().is_none_or(|obj| obj.len() != 3)
    {
        return Err("comparison coverage".into());
    }
    Ok(())
}

pub(super) fn compare(direct: &Value, restore: &Value) -> Result<Value> {
    comparison(direct)?;
    comparison(restore)?;
    if direct != restore {
        return Err("restoration differs from live predictions".into());
    }
    Ok(json!({"counts":direct["counts"],"ordered_values_sha":hash(direct)?,"max_bit_difference":0}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn old_archive_link_requires_both_transferred_receipt_and_inner_content() {
        let (_dir, session) = super::super::tests::session();
        let root = session.root;
        storage::mkdir(&root.join("records")).unwrap();
        let name = "000000-link.json";
        let body = root.join("records").join(name);
        let outside = root.join("receipts").join(name);
        let mut b = Body {
            id: name.into(),
            generation: GENERATION.into(),
            version: 1,
            purpose: SOFTWARE.into(),
            run: "verify-synthetic".into(),
            usage: json!(Usage::default()),
            utc_ns: 1,
            elapsed_ns: 1,
            record: json!({"sample":1}),
        };
        let raw = encode(&b).unwrap();
        let mut r = Receipt {
            id: name.into(),
            generation: GENERATION.into(),
            version: 1,
            purpose: "external_receipt".into(),
            run: b.run.clone(),
            order: 0,
            length: raw.len(),
            sha256: sha(&raw),
            content: hash(&b.record).unwrap(),
            previous_receipt: None,
        };
        storage::store(&body, &raw).unwrap();
        let pin = storage::store(&outside, &encode(&r).unwrap()).unwrap();
        checked_record(&root, name, Some(pin.sha256.clone())).unwrap();
        b.record["sample"] = json!(0);
        let modified = encode(&b).unwrap();
        fs::write(body, &modified).unwrap();
        r.sha256 = sha(&modified);
        let replacement = encode(&r).unwrap();
        fs::write(outside, &replacement).unwrap();
        assert_eq!(
            checked_record(&root, name, Some(pin.sha256)).unwrap_err(),
            "archive receipt chain"
        );
        assert_eq!(
            checked_record(&root, name, Some(sha(&replacement))).unwrap_err(),
            "archive content, actor or name"
        );
    }
}
