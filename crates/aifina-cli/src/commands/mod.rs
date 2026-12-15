//! Extended CLI subcommands (`aifina studio promote`, `aifina sdk package`).

pub(crate) mod addon;
pub(crate) mod pack_build;
mod pack_build_l3;
pub(crate) mod sdk_package;
pub(crate) mod studio_promote;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aifina_core::ProblemDetails;
use sha2::{Digest, Sha256};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn problem(
    status: u16,
    code: &str,
    detail: impl Into<String>,
    hint: &str,
) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into())
        .with_status(status)
        .with_hint(hint)
}

pub(crate) fn err422(code: &str, detail: impl Into<String>) -> ProblemDetails {
    problem(
        422,
        code,
        detail,
        "Inspect inputs and contracts, fix the reported violation, and retry.",
    )
}

pub(crate) fn read_bounded(path: &Path, label: &str) -> Result<String, ProblemDetails> {
    let meta = fs::metadata(path)
        .map_err(|e| err422("aifina.cli.missing_file", format!("{label}: {e}")))?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(err422(
            "aifina.cli.invalid_file",
            format!("{label} exceeds 16 MiB"),
        ));
    }
    fs::read_to_string(path)
        .map_err(|e| err422("aifina.cli.unreadable_file", format!("{label}: {e}")))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Parses `--key=val`, `--key val`, and `--verify-only` flags against an allow-list.
pub(crate) fn parse_flags(
    args: &[&str],
    value_flags: &[&str],
) -> Result<(BTreeMap<String, Vec<String>>, bool), ProblemDetails> {
    let (mut map, mut verify_only, mut i) = (BTreeMap::<String, Vec<String>>::new(), false, 0);
    while i < args.len() {
        let a = args[i];
        if a == "--verify-only" {
            verify_only = true;
        } else if let Some((k, v)) = a.split_once('=')
            && value_flags.contains(&k)
        {
            map.entry(k.into()).or_default().push(v.into());
        } else if value_flags.contains(&a) {
            i += 1;
            let v = args
                .get(i)
                .copied()
                .ok_or_else(|| err422("aifina.cli.missing_flag_value", a))?;
            map.entry(a.into()).or_default().push(v.into());
        } else {
            return Err(err422("aifina.cli.unknown_flag", a));
        }
        i += 1;
    }
    Ok((map, verify_only))
}
