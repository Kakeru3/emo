//! Software verification only. No world, device or registration overrides.
fn main() -> Result<(), String> {
    emo_training_model::resident::cohort::verify_v1()
}
