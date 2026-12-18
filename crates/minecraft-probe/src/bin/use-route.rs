//! Private, explicitly enabled physical diagnostics only.
#[path = "../lifecycle_clock.rs"]
mod lifecycle_clock;
#[path = "../use_route/mod.rs"]
mod use_route;

fn main() -> eyre::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    println!("{}", use_route::command(&args)?);
    Ok(())
}
