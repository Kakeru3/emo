use crate::{
    MAX_ARCHIVE, Prefix,
    reader::{Branch, Reader},
    wire::{self, Origin, Raw},
};
use emo_workspace_core::{
    FORMAT, Frame, Profile, Result, advance, hash,
    repository::Repository,
    source::{self, Calibration, HorizonSample, Source},
};
use persistence::{Frame as Stored, Scope, digest};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
struct History {
    role: &'static str,
    agent: String,
    branch: String,
    frames: Vec<Origin>,
}

#[derive(Serialize)]
struct Derived {
    revision: u64,
    writer_epoch: i64,
    commit_id: String,
    state: Raw,
    report: Raw,
    verify: Value,
}

#[derive(Serialize)]
struct Study {
    profile: Profile,
    derived_branch: String,
    frames: Vec<Derived>,
}

#[derive(Serialize)]
pub struct Archive {
    format: &'static str,
    mode: &'static str,
    qualification: &'static str,
    subjective_experience: &'static str,
    through: u64,
    calibration: Option<Calibration>,
    histories: Vec<History>,
    profiles: Vec<Study>,
}

impl Archive {
    pub fn encode(&self) -> Result<(Vec<u8>, Value)> {
        let mut bytes = serde_json::to_vec(self)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_ARCHIVE {
            return Err("archive exceeds 8 MiB".into());
        }
        let origins: usize = self
            .histories
            .iter()
            .flat_map(|h| &h.frames)
            .map(Origin::count)
            .sum();
        let originals = origins
            + self
                .profiles
                .iter()
                .map(|p| 2 * p.frames.len())
                .sum::<usize>();
        let summary = json!({"bytes":bytes.len(),"sha256":hex::encode(digest(&bytes)),
            "originals":originals,"through":self.through});
        Ok((bytes, summary))
    }
}

fn sample(repo: &mut Repository, p: Prefix<'_>, checked: &[Source]) -> Result<HorizonSample> {
    let first = p.through.checked_sub(2).ok_or("missing triplet")?;
    let real = repo.sample(p.scope, first)?;
    // Rebuild action, start energy, delta, elapsed time and all three
    // references from this very archive's fully recomputed source prefix.
    let offset = checked.len().checked_sub(3).ok_or("missing sample")?;
    if real != source::sample(&checked[offset..])? {
        return Err("calibration differs from captured evidence".into());
    }
    Ok(real)
}

fn verify_saved(stored: &Stored, rebuilt: &Frame, branch: &str, verified: &Value) -> Result<()> {
    let revision = u64::try_from(stored.revision)?;
    let final_digest = hash(rebuilt)?;
    if verified != &json!({"matches":true,"derived_branch":branch,
        "verified_revisions":revision,"final_digest":final_digest})
        || rebuilt.source.revision != revision
        || stored.commit_id != format!("workspace.{revision}")
        || !stored.inputs.is_empty() || !stored.message_ids.is_empty()
        || stored.digest != digest(&stored.state)
        // A successful typed replay alone would miss whitespace and unknown
        // fields discarded when deserializing a stored Workspace frame.
        || stored.state != serde_json::to_vec(rebuilt)?
    {
        return Err("stored Workspace frame or verification mismatch".into());
    }
    Ok(())
}

fn report(value: Value, src: &Source, branch: &str, writer: i64) -> Result<Raw> {
    let state = &value["source_state"];
    if state["agent_id"] != src.agent
        || state["branch_id"] != branch
        || state["state_revision"] != src.revision
        || state["writer_epoch"] != writer
        || value["created_sim_time_ms"] != src.sim_ms
    {
        return Err("report-view differs from saved source".into());
    }
    let id = value["verbal_report_view_id"]
        .as_str()
        .ok_or("missing report id")?;
    let mut bytes = serde_json::to_vec_pretty(&value)?;
    bytes.push(b'\n');
    Raw::new("report", id.into(), bytes)
}

fn study(
    reader: &mut Reader<'_>,
    repo: &mut Repository,
    p: Prefix<'_>,
    profile: Profile,
    calibration: Option<&Calibration>,
    sources: &[Source],
) -> Result<Study> {
    let s = p.scope;
    let derived_branch = format!(
        "ws.{}",
        hash(&(FORMAT, s.agent_id, s.branch_id, profile, calibration))?
    );
    if derived_branch == s.branch_id {
        return Err("overlapping workspace branch".into());
    }
    let destination = Prefix {
        scope: Scope {
            agent_id: s.agent_id,
            branch_id: &derived_branch,
        },
        through: p.through,
    };
    let saved = reader.frames(destination, Branch::Workspace)?;
    if saved.len() != sources.len() {
        return Err("incomplete Workspace prefix".into());
    }
    let mut frames = Vec::new();
    let mut previous = None;
    for (row, src) in saved.into_iter().zip(sources) {
        let revision = src.revision;
        let verify = repo.verify(s, profile, calibration.cloned(), revision)?;
        let rebuilt = advance(
            previous.as_ref(),
            src.clone(),
            profile,
            calibration.cloned(),
        )?;
        verify_saved(&row, &rebuilt, &derived_branch, &verify)?;
        let view = repo.report(s, profile, calibration.cloned(), revision)?;
        let report = report(view, src, &derived_branch, row.writer_epoch)?;
        frames.push(Derived {
            revision,
            writer_epoch: row.writer_epoch,
            state: Raw::stored("workspace", row.commit_id.clone(), row.state, &row.digest)?,
            commit_id: row.commit_id,
            report,
            verify,
        });
        previous = Some(rebuilt);
    }
    Ok(Study {
        profile,
        derived_branch,
        frames,
    })
}

pub fn capture(reader: &mut Reader<'_>, prefixes: &[Prefix<'_>]) -> Result<Archive> {
    let mut saved = Vec::new();
    for &p in prefixes {
        let mut rows = Vec::new();
        for f in reader.frames(p, Branch::Original)? {
            let snapshot = wire::preflight(p.scope, &f)?;
            rows.push((f, snapshot));
        }
        saved.push(rows);
    }
    // Neither a research origin nor an oversized frame may reach Run.
    let mut run = reader.run()?;
    let mut histories = Vec::new();
    let mut projections = Vec::new();
    for ((p, rows), role) in prefixes.iter().zip(saved).zip(["target", "fit", "heldout"]) {
        let s = p.scope;
        let mut frames = Vec::new();
        let mut sources = Vec::new();
        for (f, snapshot) in rows {
            let recompute = run.recompute(s, f.revision)?;
            let src = source::load(&mut run, s, u64::try_from(f.revision)?)?;
            let frame =
                Origin::checked(&mut reader.db, f, snapshot, &src, recompute, frames.last())?;
            frames.push(frame);
            sources.push(src);
        }
        histories.push(History {
            role,
            agent: s.agent_id.into(),
            branch: s.branch_id.into(),
            frames,
        });
        projections.push(sources);
    }
    drop(run);

    let mut repo = reader.repository()?;
    let calibration = match prefixes {
        [_] => None,
        [_, fit, heldout] => {
            let pair = Calibration {
                fit: sample(&mut repo, *fit, &projections[1])?,
                heldout: sample(&mut repo, *heldout, &projections[2])?,
            };
            pair.validate()?;
            Some(pair)
        }
        _ => return Err("invalid scope count".into()),
    };
    let mut profiles = Vec::new();
    for profile in [Profile::OnePass, Profile::TwoPass, Profile::BlockRecall] {
        profiles.push(study(
            reader,
            &mut repo,
            prefixes[0],
            profile,
            calibration.as_ref(),
            &projections[0],
        )?);
    }
    Ok(Archive {
        format: "emo.workspace-observer.v1",
        mode: "REFERENCE_ONLY",
        qualification: "NOT_QUALIFIED",
        subjective_experience: "not_determined",
        through: prefixes[0].through,
        calibration,
        histories,
        profiles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use emo_workspace_core::source::Body;

    fn initial() -> Source {
        Source {
            agent: "A".into(),
            branch: "life".into(),
            revision: 1,
            sim_ms: 0,
            phase: "initial".into(),
            body: Body {
                sequence: 0,
                energy: 900,
            },
            open: None,
            previous_frame_sha256: None,
            frame_sha256: "a".repeat(64),
            inputs: vec![],
            receipt: None,
            credits: 0,
        }
    }

    fn saved(state: Vec<u8>) -> Stored {
        Stored {
            revision: 1,
            writer_epoch: 1,
            commit_id: "workspace.1".into(),
            digest: digest(&state),
            state,
            inputs: vec![],
            message_ids: vec![],
        }
    }

    #[test]
    fn typed_equivalence_does_not_authorize_replacing_original_bytes() {
        let frame = advance(None, initial(), Profile::TwoPass, None).unwrap();
        let original = saved(serde_json::to_vec(&frame).unwrap());
        let mut verify = json!({"matches":true,"derived_branch":"ws.test","verified_revisions":1,
            "final_digest":hash(&frame).unwrap()});
        assert_ne!(verify["final_digest"], hex::encode(original.digest));
        verify_saved(&original, &frame, "ws.test", &verify).unwrap();
        let mut extra = serde_json::to_value(&frame).unwrap();
        extra["unknown"] = json!("extra");
        let mut whitespace = original.state.clone();
        whitespace.push(b'\n');
        for bytes in [whitespace, serde_json::to_vec(&extra).unwrap()] {
            let typed: Frame = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(hash(&typed).unwrap(), hash(&frame).unwrap());
            assert!(verify_saved(&saved(bytes), &frame, "ws.test", &verify).is_err());
        }
        assert!(verify_saved(&original, &frame, "another", &verify).is_err());
        verify["verified_revisions"] = json!(2);
        assert!(verify_saved(&original, &frame, "ws.test", &verify).is_err());
    }

    #[test]
    fn report_is_a_writer_bound_readout_with_cli_lf() {
        let view = json!({"verbal_report_view_id":"view.id","created_sim_time_ms":0,
            "source_state":{"agent_id":"A","branch_id":"ws.test","state_revision":1,"writer_epoch":2}});
        let src = initial();
        assert!(report(view.clone(), &src, "ws.test", 1).is_err());
        let raw = report(view.clone(), &src, "ws.test", 2).unwrap();
        let expected = format!("{}\n", serde_json::to_string_pretty(&view).unwrap());
        let value = serde_json::to_value(raw).unwrap();
        assert_eq!(value["text"], expected);
        assert_eq!(value["sha256"], hex::encode(digest(expected.as_bytes())));
    }

    #[test]
    fn archive_pin_and_limit_cover_the_final_line_feed() {
        let mut archive = Archive {
            format: "emo.workspace-observer.v1",
            mode: "REFERENCE_ONLY",
            qualification: "NOT_QUALIFIED",
            subjective_experience: "not_determined",
            through: 1,
            calibration: None,
            histories: vec![History {
                role: "target",
                agent: String::new(),
                branch: "life".into(),
                frames: vec![],
            }],
            profiles: vec![],
        };
        // Exercise just the byte envelope, without creating any DB fixtures.
        let (empty, _) = archive.encode().unwrap();
        archive.histories[0].agent = "a".repeat(MAX_ARCHIVE - empty.len());
        let (bytes, summary) = archive.encode().unwrap();
        assert_eq!(bytes.len(), MAX_ARCHIVE);
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert_eq!(summary["bytes"], MAX_ARCHIVE);
        assert_eq!(summary["sha256"], hex::encode(digest(&bytes)));
        archive.histories[0].agent.push('a');
        assert!(archive.encode().is_err());
    }
}
