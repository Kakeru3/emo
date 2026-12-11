#[path = "../tests/support/pki.rs"]
mod pki;
fn main() -> worker_rpc::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("supply fresh directory path")?;
    pki::create(std::path::Path::new(&path))
}
