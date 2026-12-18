use super::{
    PARENT_READER, check_reader, compiled_campaign_sources, registered_campaign_sources,
    source_hashes,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// SHA-256 of the Git blobs at T09s R6 (09b1187f29a732fa19341bcf1075f32dc1441d8f),
// also checked at T09t (f766a4870f069ac3d4d50c511cb511833a13744a).
// Only the middle column follows the checkout. Never regenerate the pins from the profile.
const R6: [(&str, &[u8], &str); 17] = [
    (
        "package_manifest",
        include_bytes!("../../Cargo.toml"),
        "53a92a93b1dc73b2f06f6a031e0e32c4c5e38df2065aab5873b72b8a05a9944c",
    ),
    (
        "campaign",
        include_bytes!("../campaign.rs"),
        "13561181f806231bed41ffb72cbf4722ce871188e52706ace7adb61ec3e25e7f",
    ),
    (
        "binding",
        include_bytes!("../campaign/binding.rs"),
        "4b05535b61ed350015d21c161c555f3a87431cc2241055d953d473a2c94a3f93",
    ),
    (
        "window_loss",
        include_bytes!("../campaign/update.rs"),
        "fdd345f04650174f227812d30ffa181a6d44b17dfa771aa5f487d5307912cfb3",
    ),
    (
        "window_denominators",
        include_bytes!("../campaign/denominators.rs"),
        "2fe08e891fc1fe9984d68b38640ef673607589928c53388707692dff12e4c560",
    ),
    (
        "lineage",
        include_bytes!("../campaign/provenance.rs"),
        "dce8ef670e8339bd8c081e2f5b75d99f0da6a4025d020fe61136161f7c02484a",
    ),
    (
        "checkpoint",
        include_bytes!("../checkpoint.rs"),
        "2010f260bfef0cbd9ce01995389f445c822065dbc7ad11dd08bde69003ec3fa8",
    ),
    (
        "workspace_manifest",
        include_bytes!("../../../../Cargo.toml"),
        "16986c2bcdb33f5339cee1c184843aa5a82bacdf7bf3e295e150bc8c3f5655bc",
    ),
    (
        "dependency_lock",
        include_bytes!("../../../../Cargo.lock"),
        "00d0ff442a4d59a46fea95a09e64b7b4ff3b64d38c49e1c8006db4a6e06a9c60",
    ),
    (
        "toolchain",
        include_bytes!("../../../../rust-toolchain.toml"),
        "a28f5dcc5cbeb3fe45425efaf10a4bb1a46cd22b50af04328f394b39a3fd1636",
    ),
    (
        "plan",
        include_bytes!("../../profiles/campaign-32-v1.json"),
        "8963418800863aa951da0044e90ef6bcde6ec95e37df3d828c21a1fe43eb32b7",
    ),
    (
        "generator",
        include_bytes!("../../../training-data/src/registered_v1.rs"),
        "8f95506985c1ed5e8a020df3e2d699c689f6c3c781a942ff8a4db8b14cc7512b",
    ),
    (
        "trainer",
        include_bytes!("../training.rs"),
        "894c1c46e7d73772f80f5b2b3661954a47511030a272c44cd377e359fa39c671",
    ),
    (
        "readout",
        include_bytes!("../../registered/bounded.rs"),
        "a16f062ffdc8a9ef8344f1169abcdf21f94df11b2a64a8b4b5568214478ce4f3",
    ),
    (
        "bounded",
        include_bytes!("../bounded.rs"),
        "6b970fe9fe678b7510c8d48634225bd88445507fee60d15f388c6315ae451577",
    ),
    (
        "encoder",
        include_bytes!("../../../cycle-encoder/src/model.rs"),
        "e0e5e786be35d2f79397d375eca8c8efbbd7e2500f5a05fa38a3494a24b8faa1",
    ),
    (
        "fork",
        include_bytes!("../../../training-data/src/action_fork.rs"),
        "e97d904f3f9b2004b15b696b59ccfb53eb40a80538cfdce2fe7194731910eb13",
    ),
];

const SOURCE_MISMATCH: &str = "compiled campaign does not match registered R6 sources";
const PROFILE_MISMATCH: &str = "unexpected pinned parent source contract";

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn historical_sources() -> Value {
    let mut sources = json!({});
    for (name, _, pin) in R6 {
        sources[name] = Value::from(pin);
    }
    assert_eq!(sources.as_object().unwrap().len(), R6.len());
    sources
}

#[test]
fn accepts_the_original_profile_and_all_r6_sources() {
    let expected = historical_sources();
    let profile = include_bytes!("../../profiles/single-request-parent-r6.json");
    assert_eq!(PARENT_READER, profile);
    assert_eq!(
        sha256(profile),
        "028143f9cf76a9b84e0fc0f2c3f9d831db5935fb4af49f5506e73399cde5b3ce"
    );
    assert_eq!(serde_json::from_slice::<Value>(profile).unwrap(), expected);
    assert_eq!(check_reader(PARENT_READER, expected.clone()), Ok(expected));
    eprintln!("historical R6 reader accepted all {} sources", R6.len());
}

pub(super) fn reject_changed_inputs() {
    let sources = historical_sources();
    let mut rejected = Vec::new();
    let mut reject = |case: &'static str, changed| {
        assert_eq!(
            check_reader(PARENT_READER, changed),
            Err(SOURCE_MISMATCH.into()),
            "{case}"
        );
        rejected.push(case);
    };
    for (name, _, _) in R6 {
        let mut changed = sources.clone();
        changed[name] = Value::String(sha256(b"replacement"));
        reject(name, changed);
    }
    let mut incomplete = sources.clone();
    assert!(
        incomplete
            .as_object_mut()
            .unwrap()
            .remove("binding")
            .is_some()
    );
    reject("missing binding", incomplete.clone());
    let mut extra = sources.clone();
    extra["unknown"] = Value::String(sha256(b"extra"));
    reject("unknown key", extra);

    // T08y first attempt and T06n in development. Isolate the manifest change
    // before pairing it with the corresponding lockfile.
    let mut t08y = sources.clone();
    t08y["dependency_lock"] =
        json!("dc9478d4d7a381bdd685499858312e6e548bb95ca85bf11829ee27cefb79343a");
    reject("T08y lock only", t08y);
    let mut t06n = sources.clone();
    t06n["workspace_manifest"] =
        json!("b2f761803712ce734c37fb5854f148bf29a724e5ef2843355fb533d87b143b4e");
    reject("T06n manifest only", t06n.clone());
    t06n["dependency_lock"] =
        json!("ba71235fe27b6cb1d4b9678c694a40bf162b9d583c912d3ab9cf01da3a06b395");
    reject("T06n manifest and lock", t06n);

    let substitute = serde_json::to_vec(&incomplete).unwrap();
    assert_eq!(
        check_reader(&substitute, incomplete),
        Err(PROFILE_MISMATCH.into())
    );
    let mut padded = PARENT_READER.to_vec();
    padded.push(b' ');
    assert_eq!(serde_json::from_slice::<Value>(&padded).unwrap(), sources);
    assert_eq!(check_reader(&padded, sources), Err(PROFILE_MISMATCH.into()));
    eprintln!(
        "rejected {} source changes {rejected:?} and 2 profiles (substitute, whitespace)",
        rejected.len()
    );
}

#[test]
fn compiled_reader_accepts_only_unchanged_workspace_inputs() {
    let mut current = json!({});
    let mut changed = Vec::new();
    for (name, bytes, pin) in R6 {
        let digest = sha256(bytes);
        if digest != pin {
            assert!(
                matches!(name, "workspace_manifest" | "dependency_lock"),
                "unexpected R6 change to {name}"
            );
            changed.push(name);
        }
        current[name] = Value::String(digest);
    }
    assert_eq!(compiled_campaign_sources(), current);
    let expected = if changed.is_empty() {
        Ok(historical_sources())
    } else {
        Err(SOURCE_MISMATCH.into())
    };
    assert_eq!(registered_campaign_sources(), expected);
    let verdict = expected
        .as_ref()
        .map_or_else(|err| err.as_str(), |_| "accepted");
    eprintln!(
        "compiled reader matched {}/{} R6 sources, changed {changed:?}, {verdict}",
        R6.len() - changed.len(),
        R6.len()
    );

    // Even a test edit changes the study source recorded in registration v4.
    let study = sha256(include_bytes!("../single_request.rs"));
    assert_eq!(source_hashes()["study"], study);
    assert_ne!(
        study,
        "7ce02bba198481b499d209d14c6b374654c683b5e63d609471a23845a703f9d3"
    );
    eprintln!("study SHA-256 {study} differs from T09t");
}
