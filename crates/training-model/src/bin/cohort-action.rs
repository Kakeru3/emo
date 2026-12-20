fn main() -> std::process::ExitCode {
    match emo_training_model::resident::cohort::action::cli() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("cohort-action halted ({reason})");
            std::process::ExitCode::FAILURE
        }
    }
}
