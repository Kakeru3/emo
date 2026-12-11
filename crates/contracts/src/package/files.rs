use super::{Report, Result};
use crate::{MAX_ENVELOPE_BYTES, sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
};

pub(super) fn read(root: &Path, name: &str) -> Result<Vec<u8>> {
    let path = root
        .join(name)
        .canonicalize()
        .map_err(|e| format!("{name}: {e}"))?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(format!("{name}: expected file within package").into());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ENVELOPE_BYTES {
        return Err(format!("{name}: oversized v2 design artifact").into());
    }
    Ok(bytes)
}

pub(super) fn text(root: &Path, name: &str) -> Result<String> {
    String::from_utf8(read(root, name)?).map_err(|error| format!("{name}: {error}").into())
}

fn manifest_rows(text: &str) -> Result<BTreeMap<&str, &str>> {
    let mut rows = BTreeMap::new();
    for line in text.lines() {
        let (digest, name) = line
            .split_once("  ")
            .ok_or("manifest: malformed digest row")?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || rows.insert(name, digest).is_some()
        {
            return Err(format!("manifest: duplicate path or invalid digest: {name}").into());
        }
    }
    Ok(rows)
}

pub(super) fn manifest(root: &Path, report: &mut Report) -> Result<()> {
    let supplied = text(root, "SHA256SUMS.txt")?;
    let rows = manifest_rows(&supplied)?;
    // Bind membership and digests to the released design package before accepting paths.
    let expected = manifest_rows(include_str!("../../../../docs/SHA256SUMS.txt"))?;
    if rows != expected {
        return Err("manifest: paths or hashes differ from the released v2 inventory".into());
    }
    for (name, digest) in &rows {
        if sha256(&read(root, name)?) != format!("sha256:{digest}") {
            return Err(format!("manifest: SHA-256 mismatch for {name}").into());
        }
    }
    report.pass(
        "package",
        &format!("SHA256SUMS.txt の {} ファイル", rows.len()),
    )
}

pub(super) fn idl(root: &Path, report: &mut Report) -> Result<()> {
    let name = "14_rpc_contract.proto";
    let source = text(root, name)?;
    let file =
        protox::file::File::from_source(name, &source).map_err(|e| format!("IDL: {name}: {e}"))?;
    let mut pool = protox::prost_reflect::DescriptorPool::new();
    pool.add_file_descriptor_proto(file.file_descriptor_proto().clone())
        .map_err(|e| format!("IDL: {name}: {e}"))?;
    let service_count = pool.services().count();
    let method_count: usize = pool.services().map(|s| s.methods().count()).sum();
    report.check(
        "package",
        "14_rpc_contract.proto の4サービス・8 RPCをコンパイル",
        service_count == 4 && method_count == 8,
    )
}

pub(super) fn acceptance(root: &Path, report: &mut Report) -> Result<()> {
    let categories = [
        ('C', "契約適合", 18),
        ('G', "生活機能", 6),
        ('R', "研究仮説", 12),
        ('P', "性能", 6),
    ];
    let mut expected_ids: BTreeSet<_> = categories
        .iter()
        .flat_map(|(prefix, _, count)| (1..=*count).map(move |n| format!("{prefix}{n:02}")))
        .collect();
    let source = text(root, "04_observability_and_validation.md")?;
    let mut expected_rows = Vec::new();
    for line in source.lines().filter(|line| line.starts_with('|')) {
        let cells: Vec<_> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        let mut first = cells[0].splitn(2, char::is_whitespace);
        let id = first.next().unwrap_or_default();
        let Some((_, category, _)) = categories.iter().find(|(p, _, _)| id.starts_with(*p)) else {
            continue;
        };
        if id.len() != 3 || !id.as_bytes()[1..].iter().all(u8::is_ascii_digit) {
            continue;
        }
        if !expected_ids.remove(id) || !(3..=4).contains(&cells.len()) {
            return Err(format!("acceptance: malformed or duplicate row {id}").into());
        }
        let title = first.next().map(str::trim).unwrap_or(id);
        let metrics = if cells.len() == 4 { cells[2] } else { "" };
        expected_rows.push([
            id,
            *category,
            title,
            cells[1],
            metrics,
            cells[cells.len() - 1],
            "NOT_RUN",
        ]);
    }
    report.check(
        "acceptance",
        "42受け入れ項目と全NOT_RUN",
        expected_ids.is_empty() && expected_rows.len() == 42,
    )?;
    let bytes = read(root, "11_acceptance_matrix.csv")?;
    let mut csv = csv::Reader::from_reader(bytes.as_slice());
    let header = [
        "id",
        "category",
        "title",
        "scenario",
        "metrics",
        "acceptance_criterion",
        "status",
    ];
    if !csv.headers()?.iter().eq(header) {
        return Err("acceptance: incorrect CSV header".into());
    }
    let mut actual = csv.records();
    for row in expected_rows {
        let got = actual.next().ok_or("acceptance: missing CSV row")??;
        if !got.iter().eq(row) {
            return Err(format!("acceptance: CSV differs from definition {}", row[0]).into());
        }
    }
    report.check(
        "package",
        "11 CSVの全セルを04の定義と照合",
        actual.next().is_none(),
    )
}

pub(super) fn historical_report(root: &Path, report: &mut Report) -> Result<()> {
    let markdown = text(root, "12_design_validation.md")?;
    let (_, details) = markdown
        .split_once("## 検査の詳細")
        .ok_or("report: missing detailed checks")?;
    let mut expected = Vec::new();
    for line in details
        .lines()
        .take_while(|line| !line.starts_with("## 再実行"))
    {
        if !line.starts_with('|') || line.contains("確認項目") || line.starts_with("|---") {
            continue;
        }
        let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 3 || cells[2] != "PASS" {
            return Err("report: malformed historical result".into());
        }
        expected.push((cells[0], cells[1]));
    }
    let executed: Vec<_> = report
        .rows
        .iter()
        .filter(|(category, _)| *category != "package")
        .map(|(category, label)| (*category, label.as_str()))
        .collect();
    if expected.len() != 120 || expected != executed {
        return Err(
            "report: historical category, name, status or sequence differs from executed checks"
                .into(),
        );
    }
    report.pass("package", "12 の既存120検査の区分・名前・結果を照合")
}
