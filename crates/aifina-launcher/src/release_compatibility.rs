//! Read policy exclusively from bytes bound to the signed TUF target.
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use aifina_core::{canonicalize_jcs_bytes, scan_json_strict};
use aifina_launcher::slot_ab_coordinator::LauncherError;
use aifina_launcher::tuf_aup_bundle_verifier::VerifiedAupBundle;
use semver::{Version, VersionReq};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: String,
    release_version: String,
    min_client_version: String,
    db_schema: Schema,
    protocols: Protocols,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Schema {
    min_reader_version: String,
    min_writer_version: String,
    #[serde(rename = "supportsRollbackNMinus1")]
    rollback: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Protocols {
    axlic: String,
    ir_bundle: String,
    wit_posting_hook: String,
    ui_schema: String,
    atcp_pack: String,
}

fn incompatible(_: impl std::fmt::Display) -> LauncherError {
    LauncherError::MigrationFailed("aifina.launcher.incompatible_release".into())
}

fn supports(requirement: &str, major: u64) -> bool {
    VersionReq::parse(&requirement.replace(" <", ", <"))
        .is_ok_and(|req| req.matches(&Version::new(major, 0, 0)))
}

fn validate(raw: &[u8], current: &Version, target: &str) -> Result<u32, LauncherError> {
    scan_json_strict(raw).map_err(incompatible)?;
    let value: serde_json::Value = serde_json::from_slice(raw).map_err(incompatible)?;
    if canonicalize_jcs_bytes(&value).map_err(incompatible)? != raw {
        return Err(incompatible("non-canonical"));
    }
    let release: Manifest = serde_json::from_value(value).map_err(incompatible)?;
    let schema = release.db_schema;
    let protocols = release.protocols;
    let reader = schema
        .min_reader_version
        .parse::<u32>()
        .map_err(incompatible)?;
    let writer = schema
        .min_writer_version
        .parse::<u32>()
        .map_err(incompatible)?;
    if release.schema_version != "axioma.release_compat.v1"
        || release.release_version != target
        || Version::parse(target).map_err(incompatible)? <= *current
        || Version::parse(&release.min_client_version).map_err(incompatible)? > *current
        || !schema.rollback
        || reader == 0
        || reader > writer
        || writer > i32::MAX as u32
        || reader.to_string() != schema.min_reader_version
        || writer.to_string() != schema.min_writer_version
        || !supports(&protocols.axlic, 1)
        || !supports(&protocols.atcp_pack, 2)
        || protocols.ir_bundle != "axioma.ir.bundle.v2"
        || protocols.ui_schema != "aifina.ui/v2"
        || protocols.wit_posting_hook != "aifina:docs/doc-posting-hook@1.0.0"
    {
        return Err(incompatible("policy"));
    }
    Ok(writer)
}

pub(super) struct StartupPreflight {
    pub(super) min_schema: u32,
    files: Vec<(PathBuf, [u8; 32])>,
}

impl StartupPreflight {
    pub(super) fn load(
        bundle: &VerifiedAupBundle,
        current: &Version,
    ) -> Result<Self, LauncherError> {
        let mut bytes = Vec::new();
        File::open(&bundle.bundle_path)
            .map_err(incompatible)?
            .take(bundle.size_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(incompatible)?;
        if bytes.len() as u64 != bundle.size_bytes
            || hex::encode(Sha256::digest(&bytes)) != bundle.sha256_hex
        {
            return Err(incompatible("target"));
        }
        aifina_launcher::tuf_aup_bundle_verifier::audit_archive_reader_no_zip_slip(Cursor::new(
            &bytes,
        ))?;
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(incompatible)?;
        let mut min_schema = None;
        let mut files = Vec::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(incompatible)?;
            let path = entry.enclosed_name().ok_or_else(|| incompatible("path"))?;
            if path == Path::new("release-compatibility.json") {
                if min_schema.is_some() || entry.size() > 16384 {
                    return Err(incompatible("manifest"));
                }
                let mut raw = Vec::new();
                entry
                    .take(16385)
                    .read_to_end(&mut raw)
                    .map_err(incompatible)?;
                min_schema = Some(validate(&raw, current, &bundle.target_version)?);
            } else if path
                .file_name()
                .is_some_and(|n| n == "aifina-parser-worker.exe")
                || path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
            {
                let mut hash = Sha256::new();
                let size = entry.size();
                if std::io::copy(&mut entry.take(size + 1), &mut hash).map_err(incompatible)?
                    != size
                {
                    return Err(incompatible("size"));
                }
                files.push((path, hash.finalize().into()));
            }
        }
        if cfg!(windows)
            && !files
                .iter()
                .any(|(p, _)| p == Path::new("aifina-parser-worker.exe"))
        {
            return Err(incompatible("worker"));
        }
        Ok(Self {
            min_schema: min_schema.ok_or_else(|| incompatible("missing"))?,
            files,
        })
    }

    pub(super) fn check_worker(slot: &Path) -> Result<(), LauncherError> {
        let digest = std::fs::read_to_string(slot.join("worker.sha256"))
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        let bytes = hex::decode(digest.trim()).map_err(incompatible)?;
        let hash = bytes.try_into().map_err(|_| incompatible("digest"))?;
        Self {
            min_schema: 0,
            files: vec![("aifina-parser-worker.exe".into(), hash)],
        }
        .verify_install(slot)
    }

    pub(super) fn save_worker_hash(&self, slot: &Path) -> Result<(), LauncherError> {
        if let Some((_, hash)) = self
            .files
            .iter()
            .find(|(path, _)| path == Path::new("aifina-parser-worker.exe"))
        {
            std::fs::write(slot.join("worker.sha256"), hex::encode(hash))
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        Ok(())
    }

    pub(super) fn verify_install(&self, slot: &Path) -> Result<(), LauncherError> {
        for (rel, expected) in &self.files {
            let file = slot.join(rel);
            let mut digest = Sha256::new();
            let read = File::open(&file).and_then(|mut f| std::io::copy(&mut f, &mut digest));
            if read.is_err() || <[u8; 32]>::from(digest.finalize()) != *expected {
                let code = read.err().and_then(|e| e.raw_os_error());
                let reason = match code {
                    Some(225 | 226 | 5 | 126 | 2) => {
                        "Файл недоступен. Проверьте карантин антивируса"
                    }
                    _ => "Не удалось проверить SHA-256 файла",
                };
                return Err(LauncherError::MigrationFailed(format!(
                    "aifina.launcher.startup_preflight: {reason} {} ({code:?}). Возврат к предыдущей версии.",
                    file.display()
                )));
            }
        }
        Ok(())
    }
}

pub(super) fn baseline(resources: &Path) -> Result<String, LauncherError> {
    let raw = std::fs::read(resources.join("release-compatibility.json")).map_err(incompatible)?;
    let manifest: Manifest = serde_json::from_slice(&raw).map_err(incompatible)?;
    Version::parse(&manifest.release_version).map_err(incompatible)?;
    Ok(manifest.release_version)
}
