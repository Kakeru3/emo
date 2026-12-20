//! Single-use, private stdin/stdout verifier. It has no PostgreSQL connection,
//! game connection, actuator, or command mode.
#[path = "own-deadline/mod.rs"]
mod service;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Also bound a blocked pipe if the supervising process disappears.
    let _watchdog = std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(90));
        std::process::exit(124)
    });
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 2 || std::env::vars_os().next().is_some() {
        return Err("expected one launch nonce and an empty environment".into());
    }
    let peer = service::identity(&args[1])?;
    service::serve(&peer, std::io::stdin().lock(), std::io::stdout().lock())
}
