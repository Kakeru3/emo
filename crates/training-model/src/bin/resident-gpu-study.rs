//! Continue the registered CPU resident on one physical GPU without changing stage.
use emo_training_model::resident::gpu;
use std::{env, path::Path};

fn main() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [cmd, input, output] = args.as_slice() else {
        return Err("resident-gpu-study start CPU_PARENT NEW_RUN | resume GPU_T400 NEW_RUN | compare ORIGINAL_RUN RESUMED_RUN".into());
    };
    let (p, q) = (Path::new(input), Path::new(output));
    let result = match cmd.as_str() {
        "start" => gpu::start(p, q)?,
        "resume" => gpu::resume(p, q)?,
        "compare" => gpu::compare(p, q)?,
        _ => return Err("unknown resident GPU operation".into()),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}
