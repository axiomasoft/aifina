//! Certified detached enhancement. CryptCP only receives private working copies.
use super::*;
use aifina_ports::crypto::ArchiveRestampPort;
use std::{
    fs,
    process::{Command, Stdio},
};

impl ArchiveRestampPort for SkziCryptoProvider {
    fn restamp_cades_ea(
        &self,
        original: &[u8],
        prior: &CmsSignature,
    ) -> Result<CmsSignature, ProblemDetails> {
        let before = self.verify_detached(original, prior)?;
        if !before.valid
            || !matches!(
                before.cades_level,
                CadesLevel::CadesXLongType1 | CadesLevel::CadesEA
            )
        {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "verified detached XLT1 or E-A required",
            ));
        }
        let unavailable = |e: std::io::Error| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
                .with_status(503)
        };
        let dir = tempfile::tempdir().map_err(unavailable)?;
        let data = dir.path().join("original");
        let signature = dir.path().join("original.sig");
        fs::write(&data, original).map_err(unavailable)?;
        fs::write(&signature, &prior.der_bytes).map_err(unavailable)?;
        let tsa = self.tsa_url.as_deref().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "archive TSA not configured",
            )
            .with_status(503)
        })?;
        let status = Command::new("/opt/cprocsp/bin/amd64/cryptcp")
            .args(["-enhance", "-der", "-strict", "-cadesa", "-cadestsa", tsa])
            .arg(&signature)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .map_err(unavailable)?;
        if !status.success() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "CryptCP failed to append archive timestamp",
            )
            .with_status(503));
        }
        let next = CmsSignature {
            der_bytes: fs::read(signature).map_err(unavailable)?,
            detached: true,
            level: CadesLevel::CadesEA,
        };
        let verified = self.verify_detached(original, &next)?;
        if !verified.valid || verified.cades_level != CadesLevel::CadesEA {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "CryptCP output failed detached E-A verification",
            ));
        }
        Ok(next)
    }
}
