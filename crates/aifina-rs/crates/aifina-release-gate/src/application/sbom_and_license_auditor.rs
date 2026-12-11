//! Canonical RFC 8785 JCS `CycloneDX 1.6` and `SPDX 2.3` SBOM generation, `cargo-auditable`
//! (`rust-audit-info`) lockfile cross-checking, and `deny.toml` / `BANNED_CRATES` license auditing.

use std::collections::{BTreeMap, BTreeSet};

use aifina_ci::corpus_and_writeset::BANNED_CRATES;
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex, scan_json_strict};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ReleaseGateError;
use crate::application::oci_reproducible_builder::sha256_bytes_hex;

/// Banned commercial/non-compliant UI packages across Flutter and React 19 Web.
pub const BANNED_UI_PACKAGES: [&str; 4] = [
    "trina_grid",
    "ag-grid-community",
    "ag-grid-enterprise",
    "ag-grid-react",
];

/// Package ecosystem represented in lockfiles and SBOM `purl` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SbomEcosystem {
    /// Rust Cargo crate (`Cargo.lock`).
    Cargo,
    /// Node/TypeScript npm package (`apps/aifina-web/package-lock.json`).
    Npm,
    /// Dart/Flutter pub package (`apps/aifina-client/pubspec.lock`).
    Pub,
}

/// Normalized locked dependency entry extracted from Cargo, npm, or pub lockfiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockedPackage {
    /// Dependency ecosystem.
    pub ecosystem: SbomEcosystem,
    /// Package name.
    pub name: String,
    /// Locked version string.
    pub version: String,
    /// Package URL (`pkg:<type>/<name>@<version>`).
    pub purl: String,
    /// Lowercase 64-char SHA-256 hex digest.
    pub sha256: String,
    /// Optional upstream registry or repository source URL.
    pub source: Option<String>,
    /// Optional SPDX license expression.
    pub license: Option<String>,
    /// Optional direct parent crates for wrapper-scoped ban exceptions.
    #[serde(default)]
    pub dependents: Vec<String>,
}

/// Parsed `deny.toml` license and ban policy merged with `BANNED_CRATES`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyPolicy {
    /// Globally permitted SPDX license identifiers.
    pub allowed_licenses: BTreeSet<String>,
    /// Crate-scoped permissive license exceptions.
    pub license_exceptions: BTreeMap<String, BTreeSet<String>>,
    /// Banned crate names mapped to optional approved wrapper crate sets.
    pub banned_crates: BTreeMap<String, BTreeSet<String>>,
}

fn sbom_err(msg: impl Into<String>) -> ReleaseGateError {
    ReleaseGateError::SbomLicenseViolation(msg.into())
}
fn tstr<'a>(v: &'a toml::Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(toml::Value::as_str)
}
fn jstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}
fn mk_pkg(
    ecosystem: SbomEcosystem,
    name: &str,
    version: &str,
    sha256: String,
    source: Option<String>,
    license: Option<String>,
) -> LockedPackage {
    let ty = match ecosystem {
        SbomEcosystem::Cargo => "cargo",
        SbomEcosystem::Npm => "npm",
        SbomEcosystem::Pub => "pub",
    };
    LockedPackage {
        ecosystem,
        name: name.into(),
        version: version.into(),
        purl: format!("pkg:{ty}/{name}@{version}"),
        sha256,
        source,
        license,
        dependents: Vec::new(),
    }
}

fn tstrs(v: &toml::Value, k: &str) -> impl Iterator<Item = String> {
    v.get(k)
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(str::to_owned)
}

impl DenyPolicy {
    /// Parses `deny.toml` and merges `aifina_ci::corpus_and_writeset::BANNED_CRATES`.
    pub fn from_deny_toml(toml_str: &str) -> Result<Self, ReleaseGateError> {
        let root: toml::Value = toml::from_str(toml_str).map_err(|e| sbom_err(e.to_string()))?;
        let arr = |a: &str, b: &str| {
            root.get(a)
                .and_then(|x| x.get(b))
                .and_then(toml::Value::as_array)
                .map_or(&[][..], Vec::as_slice)
        };
        let allowed_licenses = root
            .get("licenses")
            .map(|l| tstrs(l, "allow").collect())
            .unwrap_or_default();
        let mut license_exceptions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for x in arr("licenses", "exceptions") {
            if let Some(k) = tstr(x, "crate") {
                license_exceptions
                    .entry(k.into())
                    .or_default()
                    .extend(tstrs(x, "allow"));
            }
        }
        let mut banned_crates: BTreeMap<String, BTreeSet<String>> = BANNED_CRATES
            .iter()
            .map(|c| ((*c).into(), BTreeSet::new()))
            .collect();
        for x in arr("bans", "deny") {
            if let Some(n) = tstr(x, "name") {
                banned_crates
                    .entry(n.into())
                    .or_default()
                    .extend(tstrs(x, "wrappers"));
            }
        }
        Ok(Self {
            allowed_licenses,
            license_exceptions,
            banned_crates,
        })
    }
}

/// Parses `Cargo.lock` `[[package]]` tables into normalized [`LockedPackage`] entries.
pub fn parse_cargo_lock(toml_str: &str) -> Result<Vec<LockedPackage>, ReleaseGateError> {
    let root: toml::Value = toml::from_str(toml_str).map_err(|e| sbom_err(e.to_string()))?;
    let pkgs = root
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| sbom_err("no [[package]]"))?;
    Ok(pkgs
        .iter()
        .filter_map(|p| {
            let (n, v) = (tstr(p, "name")?, tstr(p, "version")?);
            let sha = tstr(p, "checksum").map_or_else(
                || sha256_bytes_hex(format!("cargo:{n}@{v}").as_bytes()),
                str::to_owned,
            );
            Some(mk_pkg(
                SbomEcosystem::Cargo,
                n,
                v,
                sha,
                tstr(p, "source").map(str::to_owned),
                None,
            ))
        })
        .collect())
}

/// Parses npm `package-lock.json` packages into [`LockedPackage`] entries.
pub fn parse_package_lock_json(json_str: &str) -> Result<Vec<LockedPackage>, ReleaseGateError> {
    let root: Value = serde_json::from_str(json_str).map_err(|e| sbom_err(e.to_string()))?;
    let pkgs = root
        .get("packages")
        .and_then(Value::as_object)
        .ok_or_else(|| sbom_err("no packages"))?;
    Ok(pkgs
        .iter()
        .filter_map(|(k, e)| {
            let v = (!k.is_empty()).then(|| jstr(e, "version"))??;
            let n = k.rsplit("node_modules/").next().unwrap_or(k);
            let int = jstr(e, "integrity").unwrap_or("");
            let sha = sha256_bytes_hex(format!("npm:{n}@{v}:{int}").as_bytes());
            Some(mk_pkg(
                SbomEcosystem::Npm,
                n,
                v,
                sha,
                jstr(e, "resolved").map(str::to_owned),
                jstr(e, "license").map(str::to_owned),
            ))
        })
        .collect())
}

#[derive(Default)]
struct PubEntry<'a> {
    name: &'a str,
    version: Option<String>,
    sha256: Option<String>,
    source: Option<String>,
    url: Option<String>,
    resolved_ref: Option<String>,
}

fn flush_pub_entry(out: &mut Vec<LockedPackage>, cur: &mut Option<PubEntry<'_>>) {
    if let Some(entry) = cur.take()
        && let Some(ver) = entry.version
    {
        let mut src = entry.source;
        if src.as_deref() == Some("git")
            && let Some(url) = entry.url
        {
            src = Some(match entry.resolved_ref {
                Some(r) => format!("git:{url}#{r}"),
                None => format!("git:{url}"),
            });
        }
        let dig = entry
            .sha256
            .unwrap_or_else(|| sha256_bytes_hex(format!("pub:{}@{ver}", entry.name).as_bytes()));
        out.push(mk_pkg(SbomEcosystem::Pub, entry.name, &ver, dig, src, None));
    }
}

/// Parses Dart `pubspec.lock` packages into normalized [`LockedPackage`] entries.
pub fn parse_pubspec_lock(yaml_str: &str) -> Result<Vec<LockedPackage>, ReleaseGateError> {
    let mut in_packages = false;
    let mut out = Vec::new();
    let mut cur: Option<PubEntry<'_>> = None;
    let unq = |s: &str| s.trim().trim_matches('"').trim_matches('\'').to_owned();
    for raw in yaml_str.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if !in_packages {
            if trimmed == "packages:" {
                in_packages = true;
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent == 0 {
            break;
        }
        if indent == 2 {
            flush_pub_entry(&mut out, &mut cur);
            if let Some(head) = trimmed.strip_suffix(':') {
                cur = Some(PubEntry {
                    name: head.trim().trim_matches('"').trim_matches('\''),
                    ..PubEntry::default()
                });
            }
            continue;
        }
        if let Some(entry) = cur.as_mut() {
            if let Some(v) = trimmed.strip_prefix("version:") {
                entry.version = Some(unq(v));
            } else if let Some(s) = trimmed.strip_prefix("sha256:") {
                entry.sha256 = Some(unq(s));
            } else if let Some(s) = trimmed.strip_prefix("source:") {
                entry.source = Some(unq(s));
            } else if let Some(u) = trimmed.strip_prefix("url:") {
                entry.url = Some(unq(u));
            } else if let Some(r) = trimmed.strip_prefix("resolved-ref:") {
                entry.resolved_ref = Some(unq(r));
            }
        }
    }
    flush_pub_entry(&mut out, &mut cur);
    Ok(out)
}

fn emit_jcs(doc: &Value) -> Result<(String, String), ReleaseGateError> {
    let jcs =
        canonicalize_jcs_string(doc).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    let sha = jcs_sha256_hex(doc).map_err(|e| ReleaseGateError::JcsFailed(e.to_string()))?;
    Ok((jcs, sha))
}

/// Generates a canonical RFC 8785 JCS `CycloneDX 1.6` SBOM and returns `(jcs_json, sha256_hex)`.
pub fn build_cyclonedx_1_6_jcs(
    name: &str,
    version: &str,
    pkgs: &[LockedPackage],
) -> Result<(String, String), ReleaseGateError> {
    let mut s = pkgs.to_vec();
    s.sort_by(|a, b| a.purl.cmp(&b.purl));
    let comps: Vec<Value> = s.iter().map(|p| json!({"type":"library","name":p.name,"version":p.version,"purl":p.purl,"hashes":[{"alg":"SHA-256","content":p.sha256}]})).collect();
    emit_jcs(
        &json!({"bomFormat":"CycloneDX","specVersion":"1.6","version":1,"metadata":{"component":{"type":"application","name":name,"version":version}},"components":comps}),
    )
}

/// Generates a canonical RFC 8785 JCS `SPDX 2.3` SBOM and returns `(jcs_json, sha256_hex)`.
pub fn build_spdx_2_3_jcs(
    name: &str,
    ns: &str,
    pkgs: &[LockedPackage],
) -> Result<(String, String), ReleaseGateError> {
    let mut s = pkgs.to_vec();
    s.sort_by(|a, b| a.purl.cmp(&b.purl));
    let list: Vec<Value> = s.iter().enumerate().map(|(i, p)| json!({"SPDXID":format!("SPDXRef-Package-{i}"),"name":p.name,"versionInfo":p.version,"downloadLocation":p.source.as_deref().unwrap_or("NOASSERTION"),"checksums":[{"algorithm":"SHA256","checksumValue":p.sha256}],"externalRefs":[{"referenceCategory":"PACKAGE-MANAGER","referenceType":"purl","referenceLocator":p.purl}]})).collect();
    emit_jcs(
        &json!({"spdxVersion":"SPDX-2.3","dataLicense":"CC0-1.0","SPDXID":"SPDXRef-DOCUMENT","name":name,"documentNamespace":ns,"packages":list}),
    )
}

/// Verifies `rust-audit-info` JSON extracted from an auditable binary matches `Cargo.lock`.
pub fn verify_cargo_auditable_matches_lock(
    binary: &str,
    audit_json: &str,
    lock: &[LockedPackage],
) -> Result<usize, ReleaseGateError> {
    if audit_json.trim().is_empty() {
        return Err(sbom_err(format!("`{binary}` missing cargo-auditable")));
    }
    scan_json_strict(audit_json.as_bytes()).map_err(|e| sbom_err(e.to_string()))?;
    let root: Value = serde_json::from_str(audit_json).map_err(|e| sbom_err(e.to_string()))?;
    let audited = root
        .get("packages")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| sbom_err("empty audit packages"))?;
    let locked: BTreeSet<(&str, &str)> = lock
        .iter()
        .filter(|p| p.ecosystem == SbomEcosystem::Cargo)
        .map(|p| (p.name.as_str(), p.version.as_str()))
        .collect();
    for entry in audited {
        let (Some(n), Some(v)) = (jstr(entry, "name"), jstr(entry, "version")) else {
            return Err(sbom_err("audit entry missing name/version"));
        };
        if !locked.contains(&(n, v)) {
            return Err(sbom_err(format!("`{binary}` crate `{n}@{v}` drift")));
        }
    }
    Ok(audited.len())
}

/// Audits packages against `BANNED_CRATES`, `deny.toml`, copyleft licenses, and unpinned `git:`.
pub fn audit_packages_against_policy(
    pkgs: &[LockedPackage],
    policy: &DenyPolicy,
) -> Result<(), ReleaseGateError> {
    for p in pkgs {
        if BANNED_UI_PACKAGES.contains(&p.name.as_str()) {
            return Err(sbom_err(format!("banned UI `{}`", p.name)));
        }
        if let Some(ws) = policy.banned_crates.get(&p.name)
            && (p.dependents.is_empty()
                || ws.is_empty()
                || !p.dependents.iter().all(|d| ws.contains(d)))
        {
            return Err(sbom_err(format!("banned crate `{}@{}`", p.name, p.version)));
        }
        if let Some(src) = p.source.as_deref()
            && (src.starts_with("git:") || src.starts_with("git+"))
            && !src
                .rsplit_once('#')
                .is_some_and(|(_, r)| r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(sbom_err(format!("unpinned git `{src}`")));
        }
        if let Some(lic) = p.license.as_deref() {
            let up = lic.to_ascii_uppercase();
            if ["AGPL-", "GPL-", "SSPL-"].iter().any(|b| up.contains(b)) {
                return Err(sbom_err(format!("forbidden license `{lic}`")));
            }
            let exc = policy.license_exceptions.get(&p.name);
            let ok = lic.split(" OR ").any(|br| {
                br.split(" AND ")
                    .map(|t| t.trim().trim_matches(|c| c == '(' || c == ')'))
                    .all(|t| {
                        policy.allowed_licenses.contains(t) || exc.is_some_and(|s| s.contains(t))
                    })
            });
            if !ok {
                return Err(sbom_err(format!("disallowed license `{lic}`")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyclonedx_spdx_cargo_auditable_and_license_ban_gate() -> Result<(), ReleaseGateError> {
        let cargo = "[[package]]\nname=\"aifina-core\"\nversion=\"0.1.0\"\nchecksum=\"1111111111111111111111111111111111111111111111111111111111111111\"\n[[package]]\nname=\"serde\"\nversion=\"1.0.219\"\nchecksum=\"2222222222222222222222222222222222222222222222222222222222222222\"\n";
        let npm = r#"{"packages":{"":{"name":"aifina-web"},"node_modules/react":{"version":"19.0.0","resolved":"https://registry.npmjs.org/react/-/react-19.0.0.tgz","integrity":"sha512-abc","license":"MIT"}}}"#;
        let pub_l = "packages:\n  flutter_rust_bridge:\n    source: hosted\n    description:\n      sha256: \"3333333333333333333333333333333333333333333333333333333333333333\"\n    version: \"2.13.0\"\n";
        let mut all = parse_cargo_lock(cargo)?;
        let cargo_only = all.clone();
        all.extend(parse_package_lock_json(npm)?);
        all.extend(parse_pubspec_lock(pub_l)?);
        assert_eq!(all.len(), 4);

        let (cdx, c_sha) = build_cyclonedx_1_6_jcs("aifina", "0.1.0", &all)?;
        let (spdx, s_sha) = build_spdx_2_3_jcs("aifina-ga", "https://axiomasoft.ru/spdx/ga", &all)?;
        assert_eq!((c_sha.len(), s_sha.len()), (64, 64));
        assert!(cdx.contains("\"specVersion\":\"1.6\"") && cdx.contains("pkg:cargo/serde@1.0.219"));
        assert!(cdx.contains("pkg:npm/react@19.0.0"));
        assert!(cdx.contains("pkg:pub/flutter_rust_bridge@2.13.0"));
        assert!(spdx.contains("\"spdxVersion\":\"SPDX-2.3\""));
        assert!(spdx.contains("\"algorithm\":\"SHA256\""));

        let ok_a = r#"{"packages":[{"name":"aifina-core","version":"0.1.0"},{"name":"serde","version":"1.0.219"}]}"#;
        let bad_a = r#"{"packages":[{"name":"serde","version":"9.9.9"}]}"#;
        assert_eq!(
            verify_cargo_auditable_matches_lock("aifina-server", ok_a, &cargo_only)?,
            2
        );
        assert!(verify_cargo_auditable_matches_lock("aifina-server", "", &cargo_only).is_err());
        assert!(verify_cargo_auditable_matches_lock("aifina-server", bad_a, &cargo_only).is_err());

        let deny = "[licenses]\nallow=[\"MIT\",\"Apache-2.0\"]\n[bans]\ndeny=[{name=\"serde_jcs\"},{name=\"duckdb\"},{name=\"gost3410\"}]\n";
        let policy = DenyPolicy::from_deny_toml(deny)?;
        audit_packages_against_policy(&all, &policy)?;
        for lic in ["AGPL-3.0-only", "GPL-3.0-only", "SSPL-1.0"] {
            let mut p = all[0].clone();
            p.license = Some(lic.into());
            assert!(audit_packages_against_policy(&[p], &policy).is_err());
        }
        for k in ["serde_jcs", "duckdb", "gost3410"] {
            let mut p = all[0].clone();
            p.name = k.into();
            assert!(audit_packages_against_policy(&[p], &policy).is_err());
        }
        let mut git = all[0].clone();
        git.source = Some("git:https://example.invalid/unpinned.git".into());
        assert!(audit_packages_against_policy(&[git], &policy).is_err());
        Ok(())
    }
}
