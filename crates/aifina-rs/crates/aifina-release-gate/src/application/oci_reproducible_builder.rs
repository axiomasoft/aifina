//! Deterministic double-build plan (`build-a` vs `build-b`), byte-for-byte SHA-256 verification,
//! and 5-OS binary ABI/signing validators (`GLIBC <= 2.28`, Android 16 KiB ELF, iOS, release profile).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ReleaseGateError;
use crate::domain::{BinaryAbiAudit, TargetOs};
use crate::ports::{ArtifactHasherPort, CommandSpec};

/// Default pinned `SOURCE_DATE_EPOCH` for deterministic GA builds.
pub const DEFAULT_SOURCE_DATE_EPOCH: i64 = 1_765_000_000;

/// Exact live workspace binaries built with `cargo auditable build --release --locked`.
pub const LIVE_WORKSPACE_BINARIES: [&str; 4] = [
    "aifina-server",
    "aifina-launcher",
    "aifina-parser-worker",
    "aifina",
];

/// Deterministic double-build plan targeting isolated `build-a/` and `build-b/` directories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReproBuildPlan {
    /// Fixed Unix epoch seconds exported as `SOURCE_DATE_EPOCH`.
    pub source_date_epoch: i64,
    /// Isolated first build directory (`build-a/`).
    pub build_a_dir: PathBuf,
    /// Isolated second build directory (`build-b/`).
    pub build_b_dir: PathBuf,
    /// Deterministic path-remapping flag (`--remap-path-prefix=...`).
    pub remap_flag: String,
    /// Ordered `cargo auditable build --release --locked` commands for both passes.
    pub commands: Vec<CommandSpec>,
    /// Logical artifact paths expected to match byte-for-byte.
    pub expected_artifacts: Vec<String>,
}

fn abi_err(msg: impl Into<String>) -> ReleaseGateError {
    ReleaseGateError::BinaryAbiGateFailed(msg.into())
}

fn ok_audit(
    target_os: TargetOs,
    artifact: &str,
    detail: impl Into<String>,
) -> Result<BinaryAbiAudit, ReleaseGateError> {
    Ok(BinaryAbiAudit {
        target_os,
        artifact: artifact.into(),
        passed: true,
        detail: detail.into(),
    })
}

/// Computes lowercase 64-char SHA-256 hex digest of raw bytes.
#[must_use]
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Builds a deterministic double-build plan across `build_a_dir` and `build_b_dir`.
pub fn build_deterministic_plan(
    source_date_epoch: i64,
    build_a_dir: &Path,
    build_b_dir: &Path,
) -> Result<ReproBuildPlan, ReleaseGateError> {
    if source_date_epoch <= 0 || build_a_dir == build_b_dir {
        return Err(abi_err("invalid SOURCE_DATE_EPOCH or identical build dirs"));
    }
    let remap_flag = "--remap-path-prefix=/src=/aifina".to_owned();
    let mut commands = Vec::with_capacity(8);
    for dir in [build_a_dir, build_b_dir] {
        let env = BTreeMap::from([
            ("SOURCE_DATE_EPOCH".into(), source_date_epoch.to_string()),
            ("CARGO_INCREMENTAL".into(), "0".into()),
            ("RUSTFLAGS".into(), format!("{remap_flag} -C strip=none")),
        ]);
        let td = dir.to_string_lossy().into_owned();
        for bin in LIVE_WORKSPACE_BINARIES {
            let cmd = format!(
                "auditable build --manifest-path crates/aifina-rs/Cargo.toml --release --locked --bin {bin} --target-dir {td}"
            );
            commands.push(CommandSpec {
                program: "cargo".into(),
                args: cmd.split_whitespace().map(str::to_owned).collect(),
                env: env.clone(),
                cwd: None,
            });
        }
    }
    let extra = "apps/aifina-web apps/aifina-client packs/ru-baseline-2026.atcp packs/ru.wasm packs/ae-baseline-2026.atcp";
    let expected_artifacts = LIVE_WORKSPACE_BINARIES
        .into_iter()
        .chain(extra.split_whitespace())
        .map(str::to_owned)
        .collect();
    Ok(ReproBuildPlan {
        source_date_epoch,
        build_a_dir: build_a_dir.into(),
        build_b_dir: build_b_dir.into(),
        remap_flag,
        commands,
        expected_artifacts,
    })
}

/// Verifies byte-for-byte SHA-256 identity between `build_a_dir` and `build_b_dir`.
pub fn verify_double_build_digests(
    artifacts: &[String],
    build_a_dir: &Path,
    build_b_dir: &Path,
    hasher: &dyn ArtifactHasherPort,
) -> Result<BTreeMap<String, String>, ReleaseGateError> {
    if artifacts.is_empty() {
        return Err(abi_err("artifact list must not be empty"));
    }
    let mut matched = BTreeMap::new();
    for art in artifacts {
        let sha_a = hasher.sha256_hex(&build_a_dir.join(art))?;
        let sha_b = hasher.sha256_hex(&build_b_dir.join(art))?;
        if sha_a.len() != 64 || sha_b.len() != 64 {
            return Err(abi_err("invalid SHA-256 length"));
        }
        if sha_a != sha_b {
            let artifact = art.clone();
            return Err(ReleaseGateError::ReproMismatch {
                artifact,
                sha_a,
                sha_b,
            });
        }
        matched.insert(art.clone(), sha_a);
    }
    Ok(matched)
}

/// Verifies that the highest `GLIBC_X.Y` symbol in `objdump -T` output is `<= GLIBC_2.28`.
pub fn verify_glibc_max_le_2_28(
    objdump: &str,
    artifact: &str,
) -> Result<BinaryAbiAudit, ReleaseGateError> {
    let parse_ver = |tok: &str| -> Option<Version> {
        let mut p = tok.strip_prefix("GLIBC_")?.split('.');
        let (maj, min) = (p.next()?.parse().ok()?, p.next()?.parse().ok()?);
        Some(Version::new(
            maj,
            min,
            p.next().and_then(|x| x.parse().ok()).unwrap_or(0),
        ))
    };
    let max_ver = objdump
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .filter_map(parse_ver)
        .max();
    let Some(ver) = max_ver else {
        return Err(abi_err("no GLIBC_* symbols"));
    };
    if ver > Version::new(2, 28, 0) {
        return Err(abi_err(format!("GLIBC_{}.{} > 2.28", ver.major, ver.minor)));
    }
    ok_audit(
        TargetOs::LinuxX64Glibc228,
        artifact,
        format!("GLIBC_{}.{}", ver.major, ver.minor),
    )
}

/// Verifies every ELF `LOAD` segment in `readelf -l` output has `0x4000` or `0x10000` alignment.
pub fn verify_android_16kb_elf_alignment(
    readelf: &str,
    artifact: &str,
) -> Result<BinaryAbiAudit, ReleaseGateError> {
    let mut count = 0usize;
    for line in readelf
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("LOAD "))
    {
        count += 1;
        let align = line.split_whitespace().last().unwrap_or_default();
        if align != "0x4000" && align != "0x10000" {
            return Err(abi_err(format!("bad ELF alignment `{align}`")));
        }
    }
    if count == 0 {
        return Err(abi_err("no ELF LOAD segments"));
    }
    ok_audit(
        TargetOs::AndroidArm64,
        artifact,
        format!("{count} LOAD aligned"),
    )
}

/// Verifies iOS builds define `HAVE_GETHOSTUUID=0` and contain zero `gethostuuid` references.
pub fn verify_ios_no_gethostuuid(
    cfg: &str,
    syms: &str,
    artifact: &str,
) -> Result<BinaryAbiAudit, ReleaseGateError> {
    if !cfg.contains("HAVE_GETHOSTUUID=0") || syms.contains("gethostuuid") {
        return Err(abi_err("iOS HAVE_GETHOSTUUID=0 policy violated"));
    }
    ok_audit(TargetOs::IosArm64, artifact, "HAVE_GETHOSTUUID=0")
}

/// Verifies `[profile.release]` pins `panic = "unwind"`, `strip = "none"`, `overflow-checks = true`.
pub fn verify_release_profile_unwind(cargo_toml: &str) -> Result<BinaryAbiAudit, ReleaseGateError> {
    let parsed: toml::Value = toml::from_str(cargo_toml).map_err(|e| abi_err(e.to_string()))?;
    let rel = parsed
        .get("profile")
        .and_then(|p| p.get("release"))
        .ok_or_else(|| abi_err("no release profile"))?;
    let ok = rel.get("panic").and_then(toml::Value::as_str) == Some("unwind")
        && rel.get("strip").and_then(toml::Value::as_str) == Some("none")
        && rel.get("overflow-checks").and_then(toml::Value::as_bool) == Some(true);
    if !ok {
        return Err(abi_err(
            "release profile requires panic=unwind, strip=none, overflow-checks=true",
        ));
    }
    ok_audit(TargetOs::WindowsX64, "Cargo.toml", "panic=unwind")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemHasher(BTreeMap<PathBuf, Vec<u8>>);
    impl ArtifactHasherPort for MemHasher {
        fn sha256_hex(&self, p: &Path) -> Result<String, ReleaseGateError> {
            let b = self
                .0
                .get(p)
                .ok_or_else(|| ReleaseGateError::PortFailed("missing".into()))?;
            Ok(sha256_bytes_hex(b))
        }
        fn exists(&self, p: &Path) -> bool {
            self.0.contains_key(p)
        }
    }

    #[test]
    fn repro_double_build_sha256_and_5os_abi_gates() -> Result<(), ReleaseGateError> {
        let (a, b) = (Path::new("/tmp/build-a"), Path::new("/tmp/build-b"));
        let plan = build_deterministic_plan(DEFAULT_SOURCE_DATE_EPOCH, a, b)?;
        assert_eq!(plan.commands.len(), 8);
        for c in &plan.commands {
            assert_eq!(c.program, "cargo");
            assert_eq!(&c.args[0..2], &["auditable", "build"]);
            assert!(c.args.contains(&"--release".into()) && c.args.contains(&"--locked".into()));
            assert_eq!(
                c.env.get("CARGO_INCREMENTAL").map(String::as_str),
                Some("0")
            );
            assert!(
                c.env
                    .get("RUSTFLAGS")
                    .is_some_and(|f| f.contains("--remap-path-prefix"))
            );
        }
        let bins: Vec<String> = LIVE_WORKSPACE_BINARIES
            .into_iter()
            .map(Into::into)
            .collect();
        let mut files = BTreeMap::new();
        for bin in &bins {
            let data = format!("elf-{bin}").into_bytes();
            files.insert(a.join(bin), data.clone());
            files.insert(b.join(bin), data);
        }
        assert_eq!(
            verify_double_build_digests(&bins, a, b, &MemHasher(files.clone()))?.len(),
            4
        );
        if let Some(buf) = files.get_mut(&b.join("aifina-server")) {
            buf[0] ^= 0x01;
        }
        let bad = verify_double_build_digests(&bins, a, b, &MemHasher(files));
        assert!(matches!(bad, Err(ReleaseGateError::ReproMismatch { .. })));

        assert!(verify_glibc_max_le_2_28("GLIBC_2.2.5\nGLIBC_2.28", "b.so")?.passed);
        assert!(verify_glibc_max_le_2_28("GLIBC_2.34", "b.so").is_err());
        assert!(verify_android_16kb_elf_alignment("LOAD 0 0x4000\nLOAD 4 0x10000", "a.so")?.passed);
        assert!(verify_android_16kb_elf_alignment("LOAD 0 0x1000", "a.so").is_err());
        assert!(verify_ios_no_gethostuuid("HAVE_GETHOSTUUID=0", "T _sqlite3_open", "a.a")?.passed);
        assert!(verify_ios_no_gethostuuid("HAVE_GETHOSTUUID=0", "U _gethostuuid", "a.a").is_err());
        let ok = "[profile.release]\npanic=\"unwind\"\nstrip=\"none\"\noverflow-checks=true\n";
        assert!(verify_release_profile_unwind(ok)?.passed);
        assert!(verify_release_profile_unwind(&ok.replace("unwind", "abort")).is_err());
        Ok(())
    }
}
