fn main() -> Result<(), Box<dyn std::error::Error>> {
    let idl = "../../docs/14_rpc_contract.proto";
    println!("cargo:rerun-if-changed={idl}");
    let fds = protox::compile([idl], ["../../docs"])?;
    tonic_prost_build::configure()
        .extern_path(".emotionai.v1.Envelope", "::emo_contracts::Envelope")
        .compile_fds(fds)?;
    Ok(())
}
