use super::*;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Card {
    pub name: String,
    pub fingerprint: String,
    pub uuid: String,
    pub pci_bus: String,
    pub driver: String,
    pub total_mib: u64,
    pub burn_physical: Option<String>,
}

fn pci(value: &str) -> Option<String> {
    let (domain, rest) = value.split_once(':')?;
    Some(format!(
        "{:04x}:{}",
        u32::from_str_radix(domain, 16).ok()?,
        rest.to_lowercase()
    ))
}
impl Card {
    pub fn inspect(d: &Device) -> Result<Self, String> {
        let id = d.identity().ok_or("no physical WGPU adapter identity")?;
        if id.name != "NVIDIA GeForce GTX 1650" || id.fingerprint.is_empty() {
            return Err(format!(
                "unregistered WGPU adapter {} {}",
                id.name, id.fingerprint
            ));
        }
        let res = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,uuid,pci.bus_id,driver_version,memory.total",
                "--format=csv,noheader,nounits",
            ])
            .output()
            .map_err(err)?;
        if !res.status.success() {
            return Err("GPU identity query failed".into());
        }
        let text = String::from_utf8(res.stdout).map_err(err)?;
        let bus = id
            .physical
            .as_ref()
            .and_then(|p| p.pci_address.as_ref())
            .and_then(|p| pci(&p.to_string()));
        let mut cards = Vec::new();
        for line in text.lines() {
            let cols = line.split(',').map(str::trim).collect::<Vec<_>>();
            if cols.len() != 5 || cols[0] != id.name {
                continue;
            }
            let address = pci(cols[2]).ok_or("invalid PCI address")?;
            if bus.as_ref().is_some_and(|b| *b != address) {
                continue;
            }
            cards.push(Self {
                name: id.name.clone(),
                fingerprint: id.fingerprint.clone(),
                uuid: cols[1].to_owned(),
                pci_bus: address,
                driver: cols[3].to_owned(),
                total_mib: cols[4].parse().map_err(err)?,
                burn_physical: bus.clone(),
            });
        }
        if cards.len() != 1 || !cards[0].uuid.starts_with("GPU-") || cards[0].total_mib != 4096 {
            return Err(
                "cannot bind the registered discrete GPU uniquely to its NVIDIA identity".into(),
            );
        }
        Ok(cards.remove(0))
    }
}

pub fn gpu() -> Result<Device, String> {
    std::panic::catch_unwind(|| {
        let d = Device::wgpu(burn::tensor::DeviceKind::DiscreteGpu(0)).autodiff();
        d.sync().map_err(err)?;
        Ok(d)
    })
    .map_err(|_| "registered discrete GPU runtime initialization failed".to_string())?
}

#[cfg(test)]
mod tests {
    use super::pci;
    #[test]
    fn nvidia_and_burn_pci_domains_identify_the_same_physical_bus() {
        assert_eq!(pci("00000000:02:00.0"), pci("0000:02:00.0"));
        assert_ne!(pci("00000000:03:00.0"), pci("0000:02:00.0"));
    }
}
