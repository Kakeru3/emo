//! Training lineage is established only when an optimizer result is published.
//! Reading, moving or copying an archive cannot start a new training invocation.
use super::{Result, err};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Invocation {
    id: String,
    starting_update: usize,
    starting_manifest_sha256: String,
}

impl Invocation {
    pub(super) fn begin(root: &Path, starting_update: usize, parent: &str) -> Result<Self> {
        // An independent identifier even when seed, output tensors and wall clock coincide.
        let unique = tempfile::Builder::new()
            .prefix(".training-")
            .rand_bytes(32)
            .tempfile_in(root)
            .map_err(err)?;
        let name = unique.path().file_name().ok_or("missing invocation id")?;
        Ok(Self {
            id: cycle_encoder::sha(name.as_encoded_bytes()),
            starting_update,
            starting_manifest_sha256: parent.to_owned(),
        })
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Publication {
    pub(super) invocation: Invocation,
    pub(super) first_update: usize,
    pub(super) last_update: usize,
}

#[derive(Serialize)]
struct Span {
    invocation: Invocation,
    trainer_binary_sha256: String,
    through_update: usize,
}

#[derive(Default, Serialize)]
pub struct Lineage {
    pub unrecorded_prefix_updates: usize,
    pub root_training_id: Option<String>,
    spans: Vec<Span>,
}

impl Lineage {
    pub(super) fn append(
        &mut self,
        record: Option<&Publication>,
        binary: Option<&str>,
        previous: usize,
        parent: &str,
        end: usize,
    ) -> Result<()> {
        let Some(record) = record else {
            if !self.spans.is_empty() {
                return Err("missing training record after recorded publication".into());
            }
            self.unrecorded_prefix_updates = end;
            return Ok(());
        };
        let invocation = &record.invocation;
        let binary = binary.ok_or("missing trainer executable")?;
        if record.first_update != previous + 1
            || record.last_update != end
            || end <= previous
            || invocation.id.len() != 64
            || !invocation
                .id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid published optimizer update range or invocation ID".into());
        }
        if let Some(last) = self.spans.last_mut()
            && last.invocation.id == invocation.id
        {
            if last.invocation != *invocation
                || last.trainer_binary_sha256 != binary
                || last.through_update != previous
            {
                return Err("inconsistent training continuation".into());
            }
            last.through_update = end;
            return Ok(());
        }
        if invocation.starting_update != previous
            || invocation.starting_manifest_sha256 != parent
            || self.spans.iter().any(|s| s.invocation.id == invocation.id)
        {
            return Err("training invocation does not start at the published checkpoint".into());
        }
        if previous == 0 {
            self.root_training_id = Some(invocation.id.clone());
        }
        self.spans.push(Span {
            invocation: invocation.clone(),
            trainer_binary_sha256: binary.to_owned(),
            through_update: end,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(id: char, start: usize, parent: &str, from: usize, end: usize) -> Publication {
        Publication {
            invocation: Invocation {
                id: id.to_string().repeat(64),
                starting_update: start,
                starting_manifest_sha256: parent.into(),
            },
            first_update: from,
            last_update: end,
        }
    }

    #[test]
    fn forks_share_the_first_updated_candidate_and_unobserved_prefixes_stay_unknown() {
        let mut run = Lineage::default();
        run.append(
            Some(&checkpoint('a', 0, "initial", 1, 1)),
            Some("trainer"),
            0,
            "initial",
            1,
        )
        .unwrap();
        run.append(
            Some(&checkpoint('a', 0, "initial", 2, 2)),
            Some("trainer"),
            1,
            "one",
            2,
        )
        .unwrap();
        run.append(
            Some(&checkpoint('b', 2, "two", 3, 8)),
            Some("newer"),
            2,
            "two",
            8,
        )
        .unwrap();
        assert_eq!(run.root_training_id, Some("a".repeat(64)));
        assert_eq!(run.spans.len(), 2);
        assert!(
            run.append(
                Some(&checkpoint('a', 8, "eight", 9, 16)),
                Some("trainer"),
                8,
                "eight",
                16
            )
            .is_err()
        );
        assert!(
            run.append(
                Some(&checkpoint('b', 2, "two", 9, 16)),
                Some("other"),
                8,
                "eight",
                16
            )
            .is_err()
        );
        assert!(
            run.append(
                Some(&checkpoint('c', 8, "wrong", 9, 16)),
                Some("trainer"),
                8,
                "eight",
                16
            )
            .is_err()
        );
        assert!(
            run.append(
                Some(&checkpoint('c', 8, "eight", 10, 16)),
                Some("trainer"),
                8,
                "eight",
                16
            )
            .is_err()
        );
        assert!(run.append(None, None, 8, "eight", 16).is_err());
        let mut inherited = Lineage::default();
        inherited.append(None, None, 0, "initial", 56).unwrap();
        inherited
            .append(
                Some(&checkpoint('c', 56, "old", 57, 64)),
                Some("trainer"),
                56,
                "old",
                64,
            )
            .unwrap();
        assert_eq!(inherited.unrecorded_prefix_updates, 56);
        assert!(inherited.root_training_id.is_none());
        assert_eq!(inherited.spans.len(), 1);
    }
}
