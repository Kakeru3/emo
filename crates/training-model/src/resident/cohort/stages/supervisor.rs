//! The parent alone keeps the comparison values, outside both series.
//! Children have no comparison input or inherited model state.
mod process;
use super::*;
use crate::resident::cohort::stream::{Usage, usage};
use process::{Inventory, Monitor, inventory};
use protocol::{Plan, Work, now, schedule};
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, os::unix::fs::PermissionsExt, path::PathBuf, time::Instant};
use storage::fs::{mkdir, private, store, sync};

struct Trial {
    root: PathBuf,
    outside: PathBuf,
    plan: Plan,
    expected: String,
    windows: Vec<engine::Summary>,
    direct: BTreeMap<Step, infer::Report>,
    outputs: Inventory,
    external: Inventory,
}
impl Trial {
    fn references(&self) -> (&Path, &Path, &str) {
        (&self.root, &self.outside, &self.expected)
    }

    fn new(c: &Context, runner: &mut Monitor, mode: Mode, series: Series) -> Result<Self> {
        let key = format!("{series:?}");
        let run = hash(&(protocol::FORMAT, mode, series, now()?, &runner.root))?[7..39].to_owned();
        let id = Identity::new(mode, series, &run)?;
        let plan = c.plan(id.clone())?;
        let pin = hash(&plan)?;
        // Pin the designated roles and exact plan before the first child
        // of this series. A retained stdout cannot choose its own plan.
        store(
            &runner.root.join(format!("{key}-plan.json")),
            &encode(&plan)?,
        )?;
        store(
            &runner.root.join(format!("{key}-assigned.json")),
            &encode(&json!({"id":id,"plan_sha":pin,"at":now()?}))?,
        )?;
        let mode = match mode {
            Mode::Check => "check",
            Mode::Full => "full",
        }
        .to_owned();
        let reply = runner.child(
            vec!["plan".into(), mode.clone(), key.clone(), run.clone()],
            &[],
        )?;
        if reply.call.op != Operation::Plan
            || reply.id != id
            || reply.plan_sha != pin
            || reply.call.input != pin
            || reply.expected != pin
            || reply.plan.as_ref() != Some(&plan)
            || !reply.windows.is_empty()
            || reply.inference.is_some()
            || !reply.records.is_empty()
        {
            return Err("plan child".into());
        }
        let root = runner.root.join(format!("{key}-originals"));
        let outside = runner.root.join(format!("{key}-receipts"));
        mkdir(&root)?;
        mkdir(&outside)?;
        let mut trial = Self {
            root,
            outside,
            plan,
            expected: pin.clone(),
            windows: vec![],
            direct: BTreeMap::new(),
            outputs: Inventory::new(),
            external: Inventory::new(),
        };
        let mut args = trial.args("start");
        args.extend([mode, key, run, pin]);
        let reply = runner.child(args, &[])?;
        trial.accept(c, runner, Operation::Start, reply)?;
        Ok(trial)
    }

    fn args(&self, op: &str) -> Vec<String> {
        vec![
            op.into(),
            self.root.to_string_lossy().into_owned(),
            self.outside.to_string_lossy().into_owned(),
        ]
    }
    fn accept(
        &mut self,
        c: &Context,
        runner: &Monitor,
        op: Operation,
        reply: Reply,
    ) -> Result<Option<infer::Report>> {
        if reply.call.op != op
            || reply.id != self.plan.id
            || reply.plan_sha != hash(&self.plan)?
            || reply.plan.is_some()
            || reply.call.input != self.expected
            || !reply.windows.starts_with(&self.windows)
        {
            return Err("child answer or prior history".into());
        }
        let writes = matches!(op, Operation::Start | Operation::Advance(_));
        if writes == (reply.expected == self.expected) {
            return Err("receipt progression".into());
        }
        storage::attest(c, &self.root, &self.outside, &self.plan, &reply)?;
        let (outputs, external) = (inventory(&self.root)?, inventory(&self.outside)?);
        if !preserved(&self.outputs, &outputs)
            || !preserved(&self.external, &external)
            || (!writes && outputs != self.outputs)
            || (op == Operation::Inspect && external != self.external)
        {
            return Err("existing file changed".into());
        }
        let id = format!("checked-{:02}", runner.count);
        store(
            &runner.root.join(format!("{id}.json")),
            &encode(&json!({
                "op":op,"caller":reply.call,"previous":self.expected,"issued":reply.expected,
                "id":reply.id,"manifest_files":outputs,"external_files":external,"confirmed":now()?
            }))?,
        )?;
        self.outputs = outputs;
        self.external = external;
        self.expected = reply.expected;
        self.windows = reply.windows;
        Ok(reply.inference)
    }

    fn command(
        &mut self,
        c: &Context,
        runner: &mut Monitor,
        op: Operation,
    ) -> Result<Option<infer::Report>> {
        // EXPECT does not advance during replay. Also compare the retained
        // file inventory before permitting another child to use this run.
        self.unchanged()?;
        let mut args = self.args(match op {
            Operation::Advance(_) => "advance",
            Operation::Inspect => "inspect",
            Operation::Replay(_) => "replay",
            _ => return Err("incorrect trial command".into()),
        });
        args.push(self.expected.clone());
        if let Operation::Advance(step) | Operation::Replay(step) = op {
            args.push(step.key().into());
        }
        let reply = runner.child(args, &schedule(&self.plan.id, self.windows.len(), op))?;
        self.accept(c, runner, op, reply)
    }
    fn train_and_inspect(
        &mut self,
        c: &Context,
        runner: &mut Monitor,
        step: Step,
    ) -> Result<Option<infer::Report>> {
        let direct = self.command(c, runner, Operation::Advance(step))?;
        let restored = self.command(c, runner, Operation::Inspect)?;
        match (step, direct, &restored) {
            (Step::Fast1, None, None) => (),
            (s, Some(live), Some(saved)) if CANDIDATES.contains(&s) => {
                live.same_prefix(saved)?;
                self.direct.insert(s, live);
            }
            _ => return Err("frozen path coverage".into()),
        }
        Ok(restored)
    }
    fn unchanged(&self) -> Result<()> {
        if inventory(&self.root)? != self.outputs || inventory(&self.outside)? != self.external {
            return Err("originals changed by rejection cases".into());
        }
        Ok(())
    }
}
fn preserved(before: &Inventory, after: &Inventory) -> bool {
    before.iter().all(|(k, v)| after.get(k) == Some(v))
}

fn check(c: &Context, runner: &mut Monitor, a: &Trial) -> Result<Value> {
    let mut b = Trial::new(c, runner, Mode::Check, Series::B)?;
    if b.command(c, runner, Operation::Advance(Step::Fast))?
        .is_some()
        || b.windows.len() != 2
        || a.windows.len() != 3
        || a.plan.id.run == b.plan.id.run
        || a.expected == b.expected
    {
        return Err("continuous series".into());
    }
    for (left, right) in a.windows.iter().zip(&b.windows) {
        left.same(right)?;
    }
    runner.check()?;
    let before = usage();
    let rejected = storage::challenge(c, a.references(), b.references(), &a.direct[&Step::Fast])?;
    if usage() != before {
        return Err("unexpected simulation during external negatives".into());
    }
    a.unchanged()?;
    b.unchanged()?;
    Ok(
        json!({"mode":"check","A":a.expected,"B":b.expected,"last_A":"mid","last_B":"fast",
        "training_rows":{"A":6400,"B":400},"updates":{"A":3,"B":2},"slow_windows":0,"full_replays":0,
        "fast1_and_fast":"semantic bit equality after continuation versus continuous control",
        "frozen_direct_restored":{"fast":1201,"mid":1201},"extra_fast_until":6000,
        "rejected_cases":rejected,"rejected_count":rejected.len(),"rejection_usage_before":before,"rejection_usage_after":usage()}),
    )
}

fn full(c: &Context, runner: &mut Monitor, a: &mut Trial) -> Result<Value> {
    runner.section(1800, false)?;
    a.train_and_inspect(c, runner, Step::Slow)?;
    let mut reports = BTreeMap::new();
    for step in CANDIDATES {
        runner.section(1800, true)?;
        let result = a
            .command(c, runner, Operation::Replay(step))?
            .ok_or("missing full replay")?;
        a.direct[&step].same_prefix(&result)?;
        reports.insert(step, result);
    }
    runner.section(600, false)?;
    let fast = &reports[&Step::Fast];
    let mid = &reports[&Step::Mid];
    fast.same_inputs(mid)?;
    fast.same_inputs(&reports[&Step::Slow])?;
    fast.same_window(&a.windows[2])?;
    mid.same_window(&a.windows[3])?;
    a.unchanged()?;
    Ok(
        json!({"mode":"full","A":a.expected,"training_rows":222400,"updates":4,"slow_windows":1,
        "full_replays":3,"replay_order":CANDIDATES,"ticks_each":END,"reset_count":0,
        "matched_prefixes":[1201,1201,1201],"matched_windows":[6000,216000],"equal_inputs":END}),
    )
}

fn execute(mode: Mode, runner: &mut Monitor, c: &Context) -> Result<Value> {
    let mut a = Trial::new(c, runner, mode, Series::A)?;
    a.train_and_inspect(c, runner, Step::Fast1)?;
    let fast = a
        .train_and_inspect(c, runner, Step::Fast)?
        .ok_or("fast restoration")?;
    a.train_and_inspect(c, runner, Step::Mid)?;
    fast.same_window(&a.windows[2])?;
    let (checks, required) = match mode {
        Mode::Check => (check(c, runner, &a)?, 11),
        Mode::Full => (full(c, runner, &mut a)?, 13),
    };
    if runner.count != required || runner.pids.len() != required || usage() != Usage::default() {
        return Err("incomplete children or parent simulation".into());
    }
    let retained = runner.check()?;
    Ok(
        json!({"checks":checks,"children_exited_zero_and_reaped":runner.count,"child_pids":runner.pids,
        "end":now()?,"retained_before_final_record":retained,"executable":c.executable,
        "reservations":0,"research":false,"scoring":0,"experience_credit":0,"qualification":"NOT_QUALIFIED",
        "subjective_experience_verdict":"not_determined","birth":false,"live":false}),
    )
}
pub(super) fn run(mode: Mode) -> Result<()> {
    let started = Instant::now();
    let begin = now()?;
    let c = Context::new()?;
    let tmp = PathBuf::from(env::var_os("TMPDIR").ok_or("dedicated TMPDIR required")?);
    private(&tmp)?;
    let root = tempfile::Builder::new()
        .prefix("cohort-stages-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(&tmp)
        .map_err(err)?
        .keep();
    sync(&tmp)?;
    private(&root)?;
    eprintln!("evidence={}", root.display());
    let call = protocol::Call::new(Operation::Plan, c.executable.clone())?;
    store(
        &root.join("begin.json"),
        &encode(
            &json!({"mode":mode,"command":env::args().collect::<Vec<_>>(),"begin":begin,
        "supervisor_pid":call.pid,"parent_pid":call.parent_pid,"executable":c.executable,"scope":"known Train Long 0"}),
        )?,
    )?;
    let result = Monitor::new(root.clone(), &c, mode, started)
        .and_then(|mut runner| execute(mode, &mut runner, &c));
    match result {
        Ok(value) => {
            let raw = encode(&value)?;
            store(&root.join("complete.json"), &raw)?;
            println!(
                "{}",
                json!({"evidence":root,"sha256":sha(&raw),"result":value})
            );
            Ok(())
        }
        Err(reason) => {
            let failure = json!({"error":reason,"at":now().ok(),"parent_counts":usage(),
                "status":"retain first failure, charge any unknown consumption to the entire planned interval, no restart"});
            if let Err(e) = store(&root.join("halt.json"), &encode(&failure)?) {
                eprintln!("cannot persist failure ({e})");
            }
            Err(reason)
        }
    }
}
