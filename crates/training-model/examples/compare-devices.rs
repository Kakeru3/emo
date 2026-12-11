use burn::module::Module;
use burn::tensor::{Device, DeviceKind};
use emo_training_data::{Kind, Spec, Stream};
use emo_training_model::{
    Forward, Model, RecurrentPass,
    checkpoint::{Manifest, weight_hash},
    values,
};
use serde_json::json;
use std::{env, path::PathBuf};

fn main() -> Result<(), String> {
    let path = PathBuf::from(env::args().nth(1).ok_or("provide a GPU checkpoint")?);
    let gpu = Device::wgpu(DeviceKind::DiscreteGpu(0));
    let cpu = Device::flex();
    let (manifest, gpu_model) = Manifest::inference(&path, &gpu)?;
    // Verify the source checkpoint normally before importing its learned parameters.
    // No optimizer or backend-specific training state is transferred.
    let cpu_model = Model::new(manifest.profile, &cpu)
        .try_load_file(path.join("model.bpk"))
        .map_err(|e| format!("{e:?}"))?;
    if weight_hash(&cpu_model) != manifest.weights_sha256 {
        return Err("weights did not round-trip to CPU".into());
    }
    let cpu_model = cpu_model.valid();
    let gpu_model = gpu_model.valid();
    let cpu_pass = RecurrentPass::inference(&cpu_model, &cpu);
    let gpu_pass = RecurrentPass::inference(&gpu_model, &gpu);
    let mut cpu_state = Forward::new(manifest.profile, &cpu);
    let mut gpu_state = Forward::new(manifest.profile, &gpu);
    let stream = Stream::new(Spec::standard(Kind::Long, 8, manifest.seed))?;
    let mut max_error = [0.0_f64; 5];
    let mut sums = [0.0; 5];
    let mut pairs = [0_u64; 5];
    for row in stream.take(1200) {
        cpu_state.step(&cpu_pass, &row);
        gpu_state.step(&gpu_pass, &row);
        let mut predictions = Vec::new();
        for (model, state, device) in [
            (&cpu_model, &cpu_state, &cpu),
            (&gpu_model, &gpu_state, &gpu),
        ] {
            let h = state.joint();
            predictions.push(values(
                model.predictions(h.clone(), model.transition(h, row.input.action, device)),
            ));
        }
        if predictions.iter().any(|x| x.len() != 30) {
            return Err("unexpected head dimension".into());
        }
        for (index, (a, b)) in predictions[0].iter().zip(&predictions[1]).enumerate() {
            let error = (f64::from(*a) - f64::from(*b)).abs();
            if !error.is_finite() {
                return Err("nonfinite paired output".into());
            }
            let horizon = index / 6;
            sums[horizon] += error;
            max_error[horizon] = max_error[horizon].max(error);
            pairs[horizon] += 1;
        }
    }
    println!(
        "{}",
        json!({"weights_sha256":manifest.weights_sha256,"history":8,"horizons_s":[1,5,30,600,3600],"pairs":pairs,"max_abs":max_error,"mean_abs":std::array::from_fn::<_,5,_>(|h| sums[h]/pairs[h] as f64)})
    );
    Ok(())
}
