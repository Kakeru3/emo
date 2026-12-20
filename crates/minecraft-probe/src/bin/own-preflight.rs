//! Restricted launcher for the registered, disconnected preflight.
fn main() -> eyre::Result<()> {
    emo_minecraft_probe::own_preflight::main_entry()
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_test_harness_is_not_the_registered_cli() {
        assert!(emo_minecraft_probe::own_preflight::main_entry().is_err());
    }
}
