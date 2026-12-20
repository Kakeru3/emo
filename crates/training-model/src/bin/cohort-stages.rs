fn main() -> std::process::ExitCode {
    match emo_training_model::resident::cohort::stages::cli() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("cohort-stages halted ({reason})");
            std::process::ExitCode::FAILURE
        }
    }
}
