use std::{
    fs,
    process::{Command, Output},
};
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_emo-training-model"))
        .args(args)
        .output()
        .unwrap()
}
fn ok(args: &[&str]) -> serde_json::Value {
    let o = run(args);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_str(String::from_utf8(o.stdout).unwrap().lines().last().unwrap()).unwrap()
}
#[test]
fn checkpoint_resumes_the_next_update_in_another_process_and_excludes_test_split() {
    let dir = std::env::temp_dir().join(format!("emo-training-model-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let names = ["one", "two", "full"].map(|n| dir.join(n).to_str().unwrap().to_string());
    let [one, two, full] = names.each_ref().map(String::as_str);
    let a = ok(&["train", "smoke", "1", one]);
    assert_ne!(a["previous_weights_sha256"], a["weights_sha256"]);
    let r = ok(&["resume", one, "1", two]);
    let c = ok(&["train", "smoke", "2", full]);
    assert_eq!(r["weights_sha256"], c["weights_sha256"]);
    for name in ["stream.json", "forward.json"] {
        assert_eq!(
            fs::read(dir.join("two").join(name)).unwrap(),
            fs::read(dir.join("full").join(name)).unwrap()
        );
    }
    let e = ok(&["evaluate", two, "8", "40"]);
    assert_eq!(e["weights_sha256"], c["weights_sha256"]);
    assert!(e["validation"]["body_pairs"].as_u64().unwrap() > 0);
    assert!(!run(&["evaluate", two, "9", "40"]).status.success());
    assert!(!run(&["evaluate", two, "0", "40"]).status.success());
    fs::write(dir.join("two/forward.json"), "{}").unwrap();
    assert!(!run(&["evaluate", two, "8", "40"]).status.success());
    fs::remove_dir_all(dir).unwrap();
}
