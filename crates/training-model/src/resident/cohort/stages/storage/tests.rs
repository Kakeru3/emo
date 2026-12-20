use super::*;
use std::{
    fs as disk,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

struct Example {
    _base: tempfile::TempDir,
    c: Context,
    root: PathBuf,
    outside: PathBuf,
    plan: Plan,
    pin: String,
}

impl Example {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().canonicalize().unwrap();
        let root = path.join("originals");
        let outside = path.join("receipts");
        mkdir(&root).unwrap();
        mkdir(&outside).unwrap();
        let c = protocol::fixture();
        let plan = c
            .plan(Identity::new(Mode::Check, Series::A, &"b".repeat(32)).unwrap())
            .unwrap();
        let pin = hash(&plan).unwrap();
        Self {
            _base: base,
            c,
            root,
            outside,
            plan,
            pin,
        }
    }
    fn register(&self) -> Result<String> {
        Ok(register(&self.root, &self.outside, self.plan.clone(), &self.pin)?.expected)
    }
    fn pair(&self) -> Pair<'_> {
        Pair::new(&self.root, &self.outside).unwrap()
    }
    fn open(&self, expected: &str) -> Result<Prefix> {
        Prefix::open(&self.c, &self.pair(), expected, Operation::Inspect)
    }
    fn intent(&self, receipt: &Receipt) -> Intent {
        let call = Call::new(Operation::Advance(Step::Fast1), hash(receipt).unwrap()).unwrap();
        Intent::new(receipt, &call).unwrap()
    }
}

#[test]
fn two_distinct_private_roots_and_both_single_writer_locks() {
    let e = Example::new();
    let before = usage();
    let alias = e.root.with_file_name("symlink");
    symlink(&e.root, &alias).unwrap();
    let inside = e.root.join("nested");
    mkdir(&inside).unwrap();
    for (a, b) in [
        (e.root.as_path(), e.root.as_path()),
        (&e.root, &inside),
        (&inside, &e.root),
        (&alias, &e.outside),
        (&e.outside, &alias),
        (Path::new("."), &e.root),
    ] {
        assert!(Pair::new(a, b).is_err());
    }
    let extra = alias.with_file_name("extra");
    mkdir(&extra).unwrap();
    let pair = e.pair();
    assert!(Pair::new(&e.root, &extra).is_err());
    assert!(Pair::new(&extra, &e.outside).is_err());
    drop(pair);
    Pair::new(&extra, &e.outside).unwrap();
    disk::set_permissions(&extra, disk::Permissions::from_mode(0o755)).unwrap();
    assert!(Pair::new(&e.root, &extra).is_err());
    assert_eq!(usage(), before);
}

#[test]
fn activation_requires_two_empty_destinations_and_exact_external_plan() {
    let e = Example::new();
    let before = usage();
    let result = register(&e.root, &e.outside, e.plan.clone(), &sha(b"other plan"));
    assert_eq!(result.err().unwrap(), "plan SHA");
    assert!(names(&e.root).unwrap().is_empty());
    assert!(names(&e.outside).unwrap().is_empty());
    let issued = e.register().unwrap();
    let initial = e.open(&issued).unwrap();
    assert_eq!(initial.receipt.boundaries.len(), 0);
    assert_eq!(initial.plan, e.plan);
    assert_eq!(e.register().unwrap_err(), "missing or extra entry");
    let other = Example::new();
    let swapped = Pair::new(&e.root, &other.outside).unwrap();
    exact(swapped.outside, []).unwrap();
    assert!(Prefix::open(&e.c, &swapped, &issued, Operation::Inspect).is_err());
    drop(swapped);
    let path = e.outside.join("plan.json");
    let mut changed = read(&path, MIB).unwrap();
    changed[1] ^= 1;
    disk::write(path, changed).unwrap();
    assert_eq!(e.open(&issued).err().unwrap(), "registration or locations");
    assert_eq!(usage(), before);
}

#[test]
fn aliases_and_noncanonical_or_oversize_payloads_never_pass_the_reader() {
    let e = Example::new();
    let path = e.root.join("body");
    store(&path, b"{}").unwrap();
    assert_eq!(read(&path, MIB).unwrap(), b"{}");
    let other = e.outside.join("alias");
    symlink(&path, &other).unwrap();
    assert_eq!(
        read(&other, MIB).unwrap_err(),
        "expected private unlinked regular file"
    );
    disk::hard_link(&path, e.outside.join("hard-link")).unwrap();
    assert_eq!(
        read(&path, MIB).unwrap_err(),
        "expected private unlinked regular file"
    );
    let empty = e.root.join("empty");
    let f = fs::create(&empty).unwrap();
    assert_eq!(read(&empty, MIB).unwrap_err(), "file size");
    f.set_len(MIB + 1).unwrap();
    assert_eq!(read(&empty, MIB).unwrap_err(), "file size");
    assert_eq!(limit("model.bpk"), 96 * MIB);
    assert_eq!(limit("adam.bpk"), 160 * MIB);
    for raw in [
        r#"{"length":1,"length":2,"sha256":"a"}"#,
        r#"{"length":0,"sha256":"b","x":1}"#,
        r#"{"length":18446744073709551616,"sha256":"b"}"#,
        r#"{"length":-1,"sha256":"b"}"#,
        r#"{"length":1, "sha256":"b"}"#,
        r#"{"length":1}"#,
        r#"{"sha256":"b","length":1}"#,
        r#"{"length":1,"sha256":"a""#,
    ] {
        assert!(decode::<Pin>(raw.as_bytes()).is_err());
    }
}

#[test]
fn alter_or_lose_a_receipt_registration_or_expected_value_without_initializing() {
    let before = usage();
    let e = Example::new();
    let pin = e.register().unwrap();
    assert_eq!(e.open("").err().unwrap(), "expected SHA-256");
    assert_eq!(
        e.open(&sha(b"other")).err().unwrap(),
        "missing external receipt"
    );
    let receipt = e.outside.join(Receipt::path(&pin).unwrap());
    let mut bytes = read(&receipt, MIB).unwrap();
    bytes[0] ^= 1;
    disk::write(&receipt, bytes).unwrap();
    assert_eq!(e.open(&pin).err().unwrap(), "external receipt digest");
    disk::rename(&receipt, e.outside.join("lost")).unwrap();
    assert_eq!(e.open(&pin).err().unwrap(), "missing external receipt");
    assert!(!receipt.exists());
    let other = Example::new();
    let pin = other.register().unwrap();
    let raw = other.root.join(REG).join("registration.json");
    let mut bytes = read(&raw, MIB).unwrap();
    bytes.pop();
    disk::write(&raw, bytes).unwrap();
    assert_eq!(other.open(&pin).err().unwrap(), "payload identity");
    disk::rename(&raw, other.root.join("lost")).unwrap();
    assert_eq!(other.open(&pin).err().unwrap(), "missing or extra entry");
    assert_eq!(usage(), before);
}

#[test]
fn inner_identity_and_location_survive_rehashing_a_forged_registration() {
    let e = Example::new();
    let original = e.register().unwrap();
    let path = e.root.join(REG).join("registration.json");
    let mut record: Registration = decode(&read(&path, MIB).unwrap()).unwrap();
    record.locations.swap(0, 1);
    let changed = encode(&record).unwrap();
    disk::write(&path, &changed).unwrap();
    let next = Receipt::new(&e.plan, &changed).unwrap();
    let expected = next.issue(&e.pair()).unwrap();
    disk::rename(
        e.outside.join(Receipt::path(&original).unwrap()),
        e.root.with_file_name("original"),
    )
    .unwrap();
    assert_eq!(
        e.open(&expected).err().unwrap(),
        "registration or locations"
    );
}

#[test]
fn no_replace_on_stage_or_external_collision_preserves_both_attempts() {
    let e = Example::new();
    let dest = e.root.join("boundary");
    mkdir(&dest).unwrap();
    let attempt = publish(&e.root, "boundary", |p| store(&p.join("body"), b"saved"));
    assert!(attempt.is_err());
    assert!(names(&dest).unwrap().is_empty());
    assert_eq!(
        read(&e.root.join(".publishing/body"), MIB).unwrap(),
        b"saved"
    );
    external(&e.outside, "receipt", b"held").unwrap();
    assert!(external(&e.outside, "receipt", b"collision").is_err());
    assert_eq!(read(&e.outside.join("receipt"), MIB).unwrap(), b"held");
    assert_eq!(
        read(&e.outside.join(".receiving"), MIB).unwrap(),
        b"collision"
    );
}

#[test]
fn failed_validation_leaves_no_commit_and_blocks_continuation() {
    let e = Example::new();
    let expected = e.register().unwrap();
    let before = usage();
    let valid = read(&e.root.join(REG).join("registration.json"), MIB).unwrap();
    let intent = e.intent(&e.open(&expected).unwrap().receipt);
    intent.reserve(&e.outside).unwrap();
    let error = publish(&e.root, "fast1", |path| {
        let p = path.join("payload");
        store(&p, b"bad bytes")?;
        Pin::new(b"true bytes").check(&read(&p, MIB)?)
    })
    .unwrap_err();
    assert_eq!(error, "payload identity");
    assert!(!e.root.join("fast1").exists());
    assert!(e.root.join(".publishing/payload").exists());
    assert_eq!(
        read(&e.root.join(REG).join("registration.json"), MIB).unwrap(),
        valid
    );
    let op = Operation::Advance(Step::Fast1);
    assert_eq!(
        Prefix::open(&e.c, &e.pair(), &expected, op).err().unwrap(),
        "missing or extra entry"
    );
    assert_eq!(usage(), before);
}

#[test]
fn failure_after_publish_never_autocompletes_external_receipt() {
    let e = Example::new();
    let expected = e.register().unwrap();
    let before = usage();
    let issued = e.open(&expected).unwrap().receipt;
    e.intent(&issued).reserve(&e.outside).unwrap();
    publish(&e.root, "fast1", |p| {
        store(&p.join("body"), b"verified fixture")
    })
    .unwrap();
    store(&e.outside.join(".receiving"), b"partial").unwrap();
    let raw = b"next receipt";
    let next = Receipt::path(&sha(raw)).unwrap();
    assert!(external(&e.outside, &next, raw).is_err());
    for op in [Operation::Advance(Step::Fast1), Operation::Inspect] {
        assert_eq!(
            Prefix::open(&e.c, &e.pair(), &expected, op).err().unwrap(),
            "missing or extra entry"
        );
    }
    assert_eq!(e.open(&sha(raw)).err().unwrap(), "missing external receipt");
    assert!(!e.outside.join(next).exists());
    assert_eq!(
        read(&e.outside.join(".receiving"), MIB).unwrap(),
        b"partial"
    );
    assert_eq!(
        read(&e.root.join("fast1/body"), MIB).unwrap(),
        b"verified fixture"
    );
    assert_eq!(
        read(&e.outside.join(Receipt::path(&expected).unwrap()), MIB).unwrap(),
        encode(&issued).unwrap()
    );
    assert_eq!(usage(), before);
}

#[test]
fn unclosed_intent_blocks_reuse_even_before_any_staged_publication() {
    let e = Example::new();
    let pin = e.register().unwrap();
    let intent = e.intent(&e.open(&pin).unwrap().receipt);
    intent.reserve(&e.outside).unwrap();
    assert!(intent.reserve(&e.outside).is_err());
    assert_eq!(
        e.open(&pin).err().unwrap(),
        "extra, incomplete or unreceipted publication"
    );
    let directory = e.outside.join("train-fast1");
    assert!(directory.join("begin.json").exists());
    assert!(!directory.join("done.json").exists());
}

#[test]
fn short_cli_output_keeps_the_reservation_open_and_blocks_reuse() {
    fn short_writer(output: &Output) -> Result<()> {
        // Enough for the header and newline, but not the sample.
        cli::write_reply(output, &mut [0u8; 3][..])
    }
    for op in [
        Operation::Start,
        Operation::Advance(Step::Fast1),
        Operation::Inspect,
        Operation::Replay(Step::Fast),
    ] {
        let e = Example::new();
        let before = usage();
        let expected = e.register().unwrap();
        let original = read(&e.outside.join(Receipt::path(&expected).unwrap()), MIB).unwrap();
        let mut intent = e.intent(&e.open(&expected).unwrap().receipt);
        intent.call.op = op;
        let reserved = matches!(op, Operation::Advance(_) | Operation::Replay(_));
        if reserved {
            intent.reserve(&e.outside).unwrap();
        }
        let response = Output {
            header: b"{}".to_vec(),
            expected: expected.clone(),
            samples: BTreeMap::from([("infer-1.json".into(), b"{}".to_vec())]),
        };
        let issued = (op != Operation::Start).then_some(&intent);
        assert!(complete(&e.outside, issued, Ok(response), short_writer).is_err());
        assert!(e.outside.join("failed.json").is_file());
        if reserved {
            let dir = e.outside.join(intent.key().unwrap());
            assert!(dir.join("begin.json").is_file());
            assert!(!dir.join("done.json").exists());
        }
        assert!(e.open(&expected).is_err());
        assert_eq!(
            read(&e.outside.join(Receipt::path(&expected).unwrap()), MIB).unwrap(),
            original
        );
        assert_eq!(usage(), before);
    }
}

#[test]
fn losing_the_whole_replay_directory_does_not_free_its_slot() {
    let e = Example::new();
    let id = Identity::new(Mode::Full, Series::A, &"c".repeat(32)).unwrap();
    let held = sha(b"full A");
    let op = Operation::Replay(Step::Fast);
    let intent = Intent {
        format: FORMAT.into(),
        id: id.clone(),
        plan_sha: sha(b"plan"),
        call: Call::new(op, held.clone()).unwrap(),
        work: schedule(&id, 4, op),
    };
    intent.reserve(&e.outside).unwrap();
    intent.finish(&e.outside, &held).unwrap();
    intent.check(&e.outside, &held).unwrap();
    let dir = e.outside.join(intent.key().unwrap());
    disk::rename(&dir, e.root.join("preserved")).unwrap();
    assert_eq!(
        intent.reserve(&e.outside).unwrap_err(),
        "candidate already reserved"
    );
    assert!(!dir.exists());
    assert!(e.outside.join("started-fast.json").is_file());
}

#[test]
fn replay_intents_require_three_distinct_read_once_slots_and_ordered_points() {
    let e = Example::new();
    let id = Identity::new(Mode::Full, Series::A, &"c".repeat(32)).unwrap();
    let held = sha(b"full A");
    for (index, step) in CANDIDATES.into_iter().enumerate() {
        let op = Operation::Replay(step);
        id.authorize(4, index, op).unwrap();
        let intent = Intent {
            format: FORMAT.into(),
            id: id.clone(),
            plan_sha: sha(b"plan"),
            call: Call::new(op, held.clone()).unwrap(),
            work: schedule(&id, 4, op),
        };
        intent.reserve(&e.outside).unwrap();
        assert!(intent.check(&e.outside, &held).is_err());
        assert!(intent.reserve(&e.outside).is_err());
        intent.finish(&e.outside, &held).unwrap();
        intent.check(&e.outside, &held).unwrap();
        assert_eq!(
            intent.check(&e.outside, &sha(b"other")).unwrap_err(),
            "unfinished or inconsistent operation"
        );
        assert!(id.authorize(4, index + 1, op).is_err());
    }
    assert_eq!(point_names("infer", 1, 216000).len(), 17);
    assert_eq!(point_names("infer", 1, 1201).len(), 14);
    assert_eq!(
        point_names("train", 201, 400),
        BTreeSet::from(["train-201.json", "train-399.json", "train-400.json"].map(str::to_owned))
    );
}
