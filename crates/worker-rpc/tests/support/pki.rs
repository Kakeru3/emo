use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
};
pub fn create(dir: &Path) -> worker_rpc::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    let key = KeyPair::generate()?;
    let mut ca = CertificateParams::new(Vec::<String>::new())?;
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name
        .push(DnType::CommonName, "single-host worker trial CA");
    ca.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::CrlSign,
    ];
    let root = ca.self_signed(&key)?.pem();
    let issuer = Issuer::new(ca, key);
    for role in ["coordinator", "worker", "guest"] {
        let dir = dir.join(role);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        fs::write(dir.join("ca.pem"), &root)?;
        let mut leaf = CertificateParams::new(if role == "worker" {
            vec!["localhost".into()]
        } else {
            vec![]
        })?;
        leaf.distinguished_name.push(DnType::CommonName, role);
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.extended_key_usages = vec![if role == "worker" {
            ExtendedKeyUsagePurpose::ServerAuth
        } else {
            ExtendedKeyUsagePurpose::ClientAuth
        }];
        let pair = KeyPair::generate()?;
        fs::write(
            dir.join(format!("{role}.pem")),
            leaf.signed_by(&pair, &issuer)?.pem(),
        )?;
        fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(format!("{role}.key")))?
            .write_all(pair.serialize_pem().as_bytes())?;
    }
    fs::copy(
        dir.join("coordinator/coordinator.pem"),
        dir.join("worker/coordinator.pem"),
    )?;
    Ok(())
}
