#[path = "../grounded_survival/mod.rs"]
mod grounded_survival;
use eyre::{Result, bail};
use grounded_survival::{Plan, Server, read};
use std::{path::Path, process::ExitCode};

fn main() -> Result<ExitCode> {
    let argv: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = argv.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["prepare", exe, root, port, mode @ ("solo" | "pair")] => {
            let plan = if *mode == "solo" {
                Plan::Solo
            } else {
                Plan::Pair
            };
            Server::start(Path::new(exe), Path::new(root), port.parse()?, plan)?
                .prepare()?
                .place_and_close()?
        }
        ["obstruct", exe, root, port] => Server::start(
            Path::new(exe),
            Path::new(root),
            port.parse()?,
            Plan::Obstructed,
        )?
        .obstruction_control()?,
        ["read", root, seal] => read(Path::new(root), seal)?,
        _ => bail!(
            "grounded-survival prepare PUMPKIN NEW_DIR PORT solo|pair\ngrounded-survival obstruct PUMPKIN NEW_DIR PORT\ngrounded-survival read DIRECTORY SHA256"
        ),
    };
    println!("{result}");
    Ok(if result["outcome"] == "grounded" {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
