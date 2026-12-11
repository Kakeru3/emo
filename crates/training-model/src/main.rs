use burn::module::Module;
use burn::tensor::Device;
use emo_training_data::{Kind, Spec, Stream};
use emo_training_model::{
    Profile,
    checkpoint::{Manifest, Run, weight_hash},
    training::{LOSS_NAMES, evaluate},
};
use serde_json::json;
use std::{env, path::Path, process::ExitCode};
const HELP: &str = "train full|smoke WINDOWS NEW_DIR | resume DIR WINDOWS NEW_DIR | next-stage DIR WINDOWS NEW_DIR | evaluate DIR VALIDATION_HISTORY TICKS | next-history DIR short|long TRAIN_HISTORY WINDOWS NEW_DIR | probe full|smoke TICKS";
fn run(args: &[String]) -> Result<(), String> {
    if args.first().is_some_and(|arg| arg == "resident") {
        return emo_training_model::resident::cli(&args[1..]);
    }
    let (d, args) = if args.first().is_some_and(|x| x == "--wgpu") {
        #[cfg(feature = "wgpu")]
        {
            (
                Device::wgpu(burn::tensor::DeviceKind::DiscreteGpu(0)).autodiff(),
                &args[1..],
            )
        }
        #[cfg(not(feature = "wgpu"))]
        {
            return Err("rebuild with --features wgpu to select the GPU".into());
        }
    } else {
        (Device::flex().autodiff(), args)
    };
    if let [cmd, name, count] = args
        && cmd == "probe"
    {
        let p = match name.as_str() {
            "full" => Profile::Full,
            "smoke" => Profile::Smoke,
            _ => return Err(HELP.into()),
        };
        let ticks = count.parse::<u64>().map_err(|_| HELP)?;
        let mut spec = Spec::standard(Kind::Long, 7, 713);
        spec.ticks = ticks;
        let stream = Stream::new(spec)?;
        let d = d.without_autodiff();
        d.seed(713);
        let m = emo_training_model::Model::new(p, &d);
        let pass = emo_training_model::RecurrentPass::inference(&m, &d);
        let mut forward = emo_training_model::Forward::new(p, &d);
        for row in stream {
            forward.step(&pass, &row);
        }
        let state = forward.save();
        let norms = state
            .h
            .map(|h| h.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>().sqrt());
        println!(
            "{}",
            json!({"initial_weights_only":true,"profile":p,"parameters":m.num_params(),"group_widths":p.dims(),"updates":[ticks,ticks/10,ticks/600],"l2_hidden":norms})
        );
        return Ok(());
    }
    if let [cmd, path, history, ticks] = args
        && cmd == "evaluate"
    {
        let d = d.without_autodiff();
        let (manifest, m) = Manifest::inference(Path::new(path), &d)?;
        let spec = Spec::standard(
            Kind::Long,
            history.parse().map_err(|_| HELP)?,
            manifest.seed,
        );
        let mut stream = Stream::new(spec)?;
        let e = evaluate(
            &m,
            manifest.profile,
            &mut stream,
            ticks.parse().map_err(|_| HELP)?,
            &d,
        )?;
        println!(
            "{}",
            json!({"validation":e,"history":history,"qualification_status":"candidate","weights_sha256":manifest.weights_sha256})
        );
        return Ok(());
    }
    let (args, history) = if let [cmd, src, kind, id, n, dst] = args
        && cmd == "next-history"
    {
        let k = match kind.as_str() {
            "short" => Kind::Short,
            "long" => Kind::Long,
            _ => return Err(HELP.into()),
        };
        (
            vec!["resume".to_owned(), src.clone(), n.clone(), dst.clone()],
            Some((k, id.parse::<u32>().map_err(|_| HELP)?)),
        )
    } else {
        (args.to_vec(), None)
    };
    let args = args.as_slice();
    let [cmd, source, n, out] = args else {
        return Err(HELP.into());
    };
    let windows: usize = n.parse().map_err(|_| HELP)?;
    if windows == 0 || Path::new(out).exists() {
        return Err("choose positive windows and a new output directory".into());
    }
    let mut run = match cmd.as_str() {
        "train" => Run::new(
            match source.as_str() {
                "full" => Profile::Full,
                "smoke" => Profile::Smoke,
                _ => return Err(HELP.into()),
            },
            713,
            &d,
        )?,
        "resume" | "next-stage" => Run::load(Path::new(source), &d)?,
        _ => return Err(HELP.into()),
    };
    if let Some((k, id)) = history {
        run.switch_history(Spec::standard(k, id, run.seed), &d)?;
    }
    if cmd == "next-stage" {
        run.next_stage(&d)?;
    }
    let before = weight_hash(&run.model);
    for _ in 0..windows {
        println!(
            "{}",
            serde_json::to_string(&run.advance(&d)?).map_err(|e| e.to_string())?
        );
    }
    let manifest = run.save(Path::new(out))?;
    println!(
        "{}",
        json!({"checkpoint":out,"training_history":run.stream.spec(),"profile":manifest.profile,"stage":manifest.stage,"tick":manifest.tick,"loss_order":LOSS_NAMES,"qualification_status":manifest.qualification_status,"previous_weights_sha256":before,"weights_sha256":manifest.weights_sha256})
    );
    Ok(())
}
fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
