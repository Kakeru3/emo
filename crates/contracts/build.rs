fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto = "../../docs/14_rpc_contract.proto";
    println!("cargo:rerun-if-changed={proto}");
    let descriptors = protox::compile([proto], ["../../docs"])?;
    prost_build::compile_fds(descriptors)?;
    Ok(())
}
