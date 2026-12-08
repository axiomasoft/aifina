use super::*;

/// Thin [`CryptoProvider`] adapter combining FSB certification gate, `libcades_ffi`, and RustCrypto inspection.
#[derive(Debug, Clone)]
pub struct SkziCryptoProvider {
    /// Installed SKZI identity checked against the FSB certification gate before signing.
    pub skzi: SkziIdentity,
    /// Current business date used for FSB certification expiry checks.
    pub current_date: BusinessDate,
    /// Path to `libcades.so` / `cades.dll` / `libcades.dylib`.
    pub libcades_path: String,
    /// Current Unix epoch seconds for validating [`HumanActorProof`].
    pub now_epoch_seconds: i64,
    /// Optional default RFC 3161 TSA server URL for CAdES-T / XLT1 / E-A operations.
    pub tsa_url: Option<String>,
}

impl SkziCryptoProvider {
    /// Creates a provider targeting CryptoPro CSP 5.0 R3 by default.
    #[must_use]
    pub fn new(skzi: SkziIdentity, current_date: BusinessDate, now_epoch_seconds: i64) -> Self {
        Self {
            skzi,
            current_date,
            libcades_path: "/opt/cprocsp/lib/amd64/libcades.so".to_owned(),
            now_epoch_seconds,
            tsa_url: None,
        }
    }
}

const fn cades_level_to_code(level: CadesLevel) -> u32 {
    match level {
        CadesLevel::CadesBes => CADES_BES,
        CadesLevel::CadesT => CADES_T,
        CadesLevel::CadesXLongType1 => CADES_X_LONG_TYPE_1,
        CadesLevel::CadesEA => CADES_A,
    }
}

impl CryptoProvider for SkziCryptoProvider {
    fn sign_detached(
        &self,
        req: SignRequest,
        proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !proof.is_valid_at(self.now_epoch_seconds) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof is missing, empty, or expired (> 300s)",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "certified SKZI libcades unavailable for doc `{}`: {e}",
                    req.doc_id
                ),
            )
            .with_status(503)
        })?;
        let thumb = parse_sha1_thumbprint(&req.cert_thumbprint_sha1)?;
        let der_bytes = invoke_sign_detached(
            syms,
            &req.payload_digest_streebog256,
            &thumb,
            cades_level_to_code(req.target_level),
            req.tsa_url.as_deref().or(self.tsa_url.as_deref()),
        )
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "libcades sign_detached failed for doc `{}`: {e}",
                    req.doc_id
                ),
            )
            .with_status(503)
        })?;
        Ok(CmsSignature {
            der_bytes,
            detached: true,
            level: req.target_level,
        })
    }

    fn verify_detached(
        &self,
        payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "402-FZ archival invariant violated: attached CMS signatures are forbidden",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let meta = self.inspect_cms_metadata(sig)?;
        let syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("certified SKZI libcades required for full GOST chain verification: {e}"),
            )
            .with_status(503)
        })?;
        let status_code = invoke_verify_detached(syms, payload, &sig.der_bytes).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("libcades verify_detached failed: {e}"),
            )
            .with_status(503)
        })?;
        let cades_level = if meta.archive_timestamp_v3_count > 0 {
            CadesLevel::CadesEA
        } else if meta.has_cades_xlt1_attrs_21_to_25 {
            CadesLevel::CadesXLongType1
        } else {
            sig.level
        };
        Ok(VerificationReport {
            valid: status_code == 0,
            cades_level,
            status_code,
            trusted_tsp_gen_time_ms: meta.archive_gen_times_ms.first().copied(),
            min_tsa_cert_not_after_ms: meta.tsa_cert_not_after_ms.iter().copied().min(),
            signer_inn: meta.signer_inn.unwrap_or_default(),
            signer_snils: meta.signer_snils,
            cert_serial_hex: meta.cert_serial_hex,
            skzi_product: self.skzi.product.clone(),
            skzi_version: self.skzi.version.clone(),
        })
    }

    fn enhance_cades(
        &self,
        sig: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "cannot enhance attached signature; 402-FZ requires detached CAdES",
            ));
        }
        check_skzi_fsb_gate(&self.skzi, self.current_date)?;
        let syms = load_libcades_once(&self.libcades_path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("certified SKZI libcades required to enhance to {target:?}: {e}"),
            )
            .with_status(503)
        })?;
        let der_bytes = invoke_enhance_cades(
            syms,
            &sig.der_bytes,
            cades_level_to_code(target),
            self.tsa_url.as_deref(),
        )
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("libcades enhance_cades({target:?}) failed: {e}"),
            )
            .with_status(503)
        })?;
        Ok(CmsSignature {
            der_bytes,
            detached: true,
            level: target,
        })
    }

    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        if !sig.detached {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "attached CMS signatures are forbidden by 402-FZ policy",
            ));
        }
        inspect_cms_der(&sig.der_bytes)
    }
}
