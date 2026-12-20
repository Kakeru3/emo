//! Use the same executable for the supervisor and its two isolated children.
fn main() -> Result<(), String> {
    emo_training_model::resident::parent_delta::entry()
}
