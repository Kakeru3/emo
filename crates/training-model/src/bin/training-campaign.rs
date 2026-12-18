#[path = "../audit/baseline.rs"]
pub mod baseline;
#[path = "../campaign_cli/implementation.rs"]
mod implementation;
#[path = "../audit/metrics.rs"]
pub mod metrics;
mod score {
    include!("../campaign_cli/score.rs");
    pub mod coverage {
        include!("../campaign_cli/coverage.rs");
    }
}
use emo_training_model::campaign;
use std::{env, path::Path};
fn boundary(s: &str) -> Result<usize, String> {
    s.parse().map_err(|_| "invalid chunk boundary".into())
}
fn main() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if env::var("RAYON_NUM_THREADS").as_deref() != Ok("1") {
        return Err("set RAYON_NUM_THREADS=1 for this CPU reference".into());
    }
    let value = match args.as_slice() {
        [c] if c=="execution" => implementation::identity()?,
        [c,archive,reference] if c=="verify-implementation" => implementation::compare(Path::new(archive),Path::new(reference))?,
        [c] if c=="plan" => {
            let plan=campaign::Plan::registered()?;
            serde_json::json!({"sha256":campaign::PLAN_HASH,"registration":serde_json::from_slice::<serde_json::Value>(campaign::PLAN).map_err(|e|e.to_string())?,"windows":plan.windows()?})
        }
        [c,src,root,end] if c=="train" => {
            campaign::train(Path::new(src),Path::new(root),boundary(end)?)?
        }
        [c,root] if c=="progress" => campaign::progress(Path::new(root))?,
        [c,root] if c=="check" => campaign::check(Path::new(root))?,
        [c,left,right,end] if c=="compare-prefix" => {
            campaign::compare_prefix(Path::new(left),Path::new(right),boundary(end)?)?
        }
        [c,root,out] if c=="score" => score::score(Path::new(root),Path::new(out))?,
        [c,mode,root,prefix,out] if c=="score-six-hour" => {
            score::coverage::run(mode,Path::new(root),Path::new(prefix),Path::new(out))?
        }
        _ => return Err("usage: training-campaign execution | verify-implementation ARCHIVE ORIGINAL_PREFIX_DIR | plan | train ORIGINAL ROOT END | progress ROOT | check ROOT | compare-prefix ROOT ROOT END | score ROOT SCORE_DIR | score-six-hour archived|retrained|equivalent ROOT ORIGINAL_PREFIX_DIR NEW_DIR".into()),
    };
    implementation::receipt(&args, &value)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
    );
    Ok(())
}
