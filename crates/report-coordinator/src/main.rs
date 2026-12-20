fn main() -> std::process::ExitCode {
    match report_coordinator::run() {
        Ok(result) => {
            println!("{result}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            if let Some(detail) = e
                .downcast_ref::<postgres::Error>()
                .and_then(|p| p.as_db_error())
            {
                eprintln!("{}", detail.message());
            }
            std::process::ExitCode::FAILURE
        }
    }
}
