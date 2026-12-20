//! 単発譲渡専用。通常のゲーム CLI にはモードを追加しない。
#[path = "../inventory_loss/mod.rs"]
mod inventory_loss;
fn main() -> eyre::Result<()> {
    inventory_loss::main()
}
