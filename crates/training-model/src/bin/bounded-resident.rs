#[path = "../bounded_cli/assessment.rs"]
mod assessment;
#[path = "../audit/baseline.rs"]
pub mod baseline;
#[path = "../audit/metrics.rs"]
pub mod metrics;
use emo_training_model::bounded;
use std::{env, path::Path};
fn main() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let value=match args.as_slice(){
        [cmd,input,out,n] if matches!(cmd.as_str(),"train"|"resume")=>{
            let count=n.parse().map_err(|_|"invalid budget")?;
            let result=bounded::train(cmd=="resume",Path::new(input),Path::new(out),count)?;
            serde_json::to_value(result).map_err(|e|e.to_string())?
        },
        [cmd,path] if cmd=="check"=>bounded::check(Path::new(path))?,
        [cmd,path,out] if cmd=="evaluate"=>assessment::run(Path::new(path),Path::new(out))?,
        _=>return Err("usage: bounded-resident train|resume INPUT NEW_DIR COMPLETED_WINDOWS | check CHECKPOINT | evaluate CHECKPOINT NEW_RESULT_DIR".into()),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
    );
    Ok(())
}
