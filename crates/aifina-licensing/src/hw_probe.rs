//! Deterministic local host hardware trait probe & JSON loader for `3-of-5` hardware quorum
//! (`os_machine_id`, `smbios_uuid`, `cpu_topology`, `boot_volume_uuid`, `primary_nic_pcie`).
//!
//! Pure safe Rust (`#![forbid(unsafe_code)]`, zero floats, zero subprocesses).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aifina_core::{ProblemDetails, scan_json_strict};
use serde_json::Value;

use crate::envelope_types::HwBindingV1;
use crate::hw_quorum_shamir::{
    CANONICAL_HW_TRAITS, HW_QUORUM_THRESHOLD_K, HW_QUORUM_TOTAL_N, HwTraitKind,
    compute_hw_trait_digest,
};

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn probe_os_machine_id() -> Option<String> {
    read_trimmed("/etc/machine-id").or_else(|| read_trimmed("/var/lib/dbus/machine-id"))
}

fn probe_smbios_uuid() -> Option<String> {
    if let Some(uuid) = read_trimmed("/sys/class/dmi/id/product_uuid")
        .or_else(|| read_trimmed("/sys/devices/virtual/dmi/id/product_uuid"))
    {
        return Some(uuid);
    }
    let parts: Vec<String> = [
        "/sys/class/dmi/id/sys_vendor",
        "/sys/class/dmi/id/product_name",
        "/sys/class/dmi/id/board_vendor",
        "/sys/class/dmi/id/board_name",
        "/sys/class/dmi/id/bios_vendor",
        "/sys/class/dmi/id/bios_version",
    ]
    .into_iter()
    .filter_map(read_trimmed)
    .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("|"))
    }
}

fn probe_cpu_topology() -> Option<String> {
    let parallelism = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let mut vendor = String::new();
    let mut model = String::new();
    if let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") {
        for line in cpuinfo.lines() {
            if vendor.is_empty()
                && let Some(rest) = line.strip_prefix("vendor_id")
                && let Some((_, v)) = rest.split_once(':')
            {
                vendor = v.trim().to_owned();
            }
            if model.is_empty()
                && let Some(rest) = line.strip_prefix("model name")
                && let Some((_, v)) = rest.split_once(':')
            {
                model = v.trim().to_owned();
            }
            if !vendor.is_empty() && !model.is_empty() {
                break;
            }
        }
    }
    let arch = std::env::consts::ARCH;
    if vendor.is_empty() && model.is_empty() {
        Some(format!("{arch}:cpus={parallelism}"))
    } else {
        Some(format!("{arch}:{vendor}:{model}:cpus={parallelism}"))
    }
}

fn probe_boot_volume_uuid() -> Option<String> {
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").ok()?;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let lfields: Vec<&str> = left.split_whitespace().collect();
        if lfields.get(4).copied() != Some("/") {
            continue;
        }
        let dev_maj_min = lfields.get(2).copied().unwrap_or("");
        let rfields: Vec<&str> = right.split_whitespace().collect();
        let fstype = rfields.first().copied().unwrap_or("");
        let source = rfields.get(1).copied().unwrap_or("");

        // Prefer stable `/dev/disk/by-uuid` entry matching the root block device when present.
        if let Ok(canonical_src) = fs::canonicalize(source)
            && let Ok(entries) = fs::read_dir("/dev/disk/by-uuid")
        {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|e| {
                    let target = fs::canonicalize(e.path()).ok()?;
                    if target == canonical_src {
                        e.file_name().into_string().ok()
                    } else {
                        None
                    }
                })
                .collect();
            names.sort();
            if let Some(uuid) = names.into_iter().next() {
                return Some(uuid);
            }
        }

        let summary = format!("{dev_maj_min}:{fstype}:{source}");
        if !summary.trim_matches(':').is_empty() {
            return Some(summary);
        }
    }
    None
}

fn probe_primary_nic_pcie() -> Option<String> {
    let entries = fs::read_dir("/sys/class/net").ok()?;
    let mut ifaces: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name != "lo")
        .collect();
    ifaces.sort();

    for iface in ifaces {
        let base = Path::new("/sys/class/net").join(&iface);
        let Some(mac) = read_trimmed(base.join("address")) else {
            continue;
        };
        if mac == "00:00:00:00:00:00" {
            continue;
        }
        let pci_slot = fs::read_to_string(base.join("device/uevent"))
            .ok()
            .and_then(|uev| {
                uev.lines()
                    .find_map(|l| l.strip_prefix("PCI_SLOT_NAME="))
                    .map(|s| s.trim().to_owned())
            });
        return match pci_slot {
            Some(slot) if !slot.is_empty() => Some(format!("{iface}:{mac}:{slot}")),
            _ => Some(format!("{iface}:{mac}")),
        };
    }
    None
}

/// Probes the local machine's 5 canonical hardware traits (`os_machine_id`, `smbios_uuid`,
/// `cpu_topology`, `boot_volume_uuid`, `primary_nic_pcie`) for `3-of-5` quorum verification.
#[must_use]
pub fn probe_local_hw_traits() -> BTreeMap<HwTraitKind, String> {
    let mut map = BTreeMap::new();
    if let Some(v) = probe_os_machine_id() {
        map.insert(HwTraitKind::OsMachineId, v);
    }
    if let Some(v) = probe_smbios_uuid() {
        map.insert(HwTraitKind::SmbiosUuid, v);
    }
    if let Some(v) = probe_cpu_topology() {
        map.insert(HwTraitKind::CpuTopology, v);
    }
    if let Some(v) = probe_boot_volume_uuid() {
        map.insert(HwTraitKind::BootVolumeUuid, v);
    }
    if let Some(v) = probe_primary_nic_pcie() {
        map.insert(HwTraitKind::PrimaryNicPcie, v);
    }
    map
}

/// Parses a JSON object (`{"os_machine_id": "...", ...}` or `{"traits": {...}}`) into hardware traits.
pub fn parse_hw_traits_json(raw: &str) -> Result<BTreeMap<HwTraitKind, String>, ProblemDetails> {
    scan_json_strict(raw.as_bytes()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("invalid hw traits JSON: {e}"),
        )
        .with_status(503)
    })?;
    let root: Value = serde_json::from_str(raw).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("malformed hw traits JSON: {e}"),
        )
        .with_status(503)
    })?;
    let obj = root
        .get("traits")
        .and_then(Value::as_object)
        .or_else(|| root.as_object())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "hw traits JSON must be an object mapping trait names to strings",
            )
            .with_status(503)
        })?;

    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let kind = HwTraitKind::parse(k).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("unknown hardware trait key `{k}`"),
            )
            .with_status(503)
        })?;
        let val = v.as_str().map(str::trim).unwrap_or("");
        if val.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("hardware trait `{k}` value must be a non-empty string"),
            )
            .with_status(503));
        }
        out.insert(kind, val.to_owned());
    }
    Ok(out)
}

/// Builds a canonical `3-of-5` [`HwBindingV1`] from `install_salt_hex` and 5 local hardware traits.
pub fn build_hw_binding_from_traits(
    install_salt_hex: &str,
    traits: &BTreeMap<HwTraitKind, String>,
) -> Result<HwBindingV1, ProblemDetails> {
    let mut digests = Vec::with_capacity(usize::from(HW_QUORUM_TOTAL_N));
    for kind in CANONICAL_HW_TRAITS {
        let raw = traits.get(&kind).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("missing required hardware trait `{}`", kind.as_str()),
            )
        })?;
        digests.push(compute_hw_trait_digest(install_salt_hex, kind, raw)?);
    }
    Ok(HwBindingV1 {
        threshold_k: HW_QUORUM_THRESHOLD_K,
        total_n: HW_QUORUM_TOTAL_N,
        install_salt_hex: install_salt_hex.to_owned(),
        trait_digests: digests,
    })
}
