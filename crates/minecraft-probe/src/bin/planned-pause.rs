//! One planned, bounded REFERENCE_ONLY pause. See fixture/planned-pause-v1.md.
#[path = "../planned_pause/mod.rs"]
mod planned_pause;

fn main() -> eyre::Result<()> {
    planned_pause::main()
}
