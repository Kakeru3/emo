#[path = "../lifecycle_clock.rs"]
mod lifecycle_clock;
#[path = "../world_clock/mod.rs"]
mod world_clock;

fn main() -> eyre::Result<std::process::ExitCode> {
    let result = world_clock::command(std::env::args().skip(1).collect())?;
    println!("{result}");
    Ok(if result["ok"] == true {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    })
}
