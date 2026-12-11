//! `HumanActorProof`-verified Outbox envelope builder for FTS StatForm and FNS KND 1151088.

use super::bad422;
use aifina_authz::{HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence};
use aifina_config_marketplaces::invalid;
use aifina_core::{
    ActorKind, BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_pack_ru_connector::eaeu::{EaeuCompliancePolicy, statform_xml::StatFormPackage};
use aifina_pack_ru_connector::tks::approval::{ABILITY, forbidden};
use aifina_ports::{HumanActorProof, TaxAgency};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::json;

/// Transactional Outbox topic for FTS StatForm XML submissions (PP RF No. 891).
pub const TOPIC_FTS_STATFORM: &str = "ru.eaeu.fts_statform";
/// Transactional Outbox topic for FNS indirect-tax declarations (KND 1151088).
pub const TOPIC_KND_1151088: &str = "ru.eaeu.knd1151088";

/// Interactive human confirmation bundle verified before queueing external EAEU filings.
pub struct HumanSubmissionApproval<'a> {
    /// Step-up MFA or WebAuthn human confirmation proof (`<= 300s`).
    pub proof: &'a HumanActorProof,
    /// Server-verified MFA evidence bound to [`ABILITY`].
    pub evidence: &'a TrustedMfaEvidence,
    /// Must be `false`; AI-delegated executions are unconditionally forbidden.
    pub delegated_by_ai: bool,
}

/// Typed input for queueing an EAEU import indirect-tax declaration (`KND 1151088`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Knd1151088Input {
    /// Reporting month `YYYY-MM`.
    pub reporting_month: String,
    /// ISO2 or OKSM partner country code.
    pub country_code: String,
    /// Positive import indirect-tax base (`WireMoney`).
    pub indirect_tax_base: WireMoney,
    /// Non-negative import indirect VAT in the same currency (`WireMoney`).
    pub indirect_vat: WireMoney,
    /// Statutory filing due date (20th of next month).
    pub due_on: BusinessDate,
    /// Accompanying import statement reference.
    pub import_statement_ref: String,
}

/// Canonical RFC 8785 JCS Outbox envelope ready for transactional persistence (`0` network I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EaeuOutboxEnvelope {
    /// Prefixed ULID (`eae_...` for FTS StatForm, `imp_...` for KND 1151088).
    pub envelope_id: PrefixedUlid,
    /// Outbox topic key.
    pub topic: &'static str,
    /// Owning organization.
    pub org_id: OrgId,
    /// Statutory agency enum (`None` for FTS, `Some(TaxAgency::Fns)` for KND 1151088).
    pub agency: Option<TaxAgency>,
    /// Deterministic RFC 8785 JCS idempotency key.
    pub idempotency_key: String,
    /// Canonical RFC 8785 JCS JSON payload.
    pub payload_jcs: String,
    /// SHA-256 hex digest of `payload_jcs`.
    pub payload_sha256: String,
}

fn verify_human<'a>(
    ctx: &TenantCtx,
    approval: Option<&'a HumanSubmissionApproval<'a>>,
    now: i64,
) -> Result<&'a HumanActorProof, ProblemDetails> {
    let a = approval.ok_or_else(forbidden)?;
    let bad_op = a.evidence.bound_operation.as_deref() != Some(ABILITY);
    if a.delegated_by_ai || ctx.actor_kind != ActorKind::Human || bad_op {
        return Err(forbidden());
    }
    let b = OperationProofBinding {
        payment_scope: None,
        ability_key: ABILITY.into(),
        amount_minor: None,
        account: None,
    };
    HumanActorProofVerifier::verify(
        Some(a.proof),
        Some(a.evidence),
        &ctx.actor_id,
        &ctx.session_id,
        Some(&b),
        now,
    )?;
    Ok(a.proof)
}

fn seal(
    prefix: &str,
    topic: &'static str,
    org_id: OrgId,
    agency: Option<TaxAgency>,
    body: &impl Serialize,
    seed: &impl Serialize,
) -> Result<EaeuOutboxEnvelope, ProblemDetails> {
    Ok(EaeuOutboxEnvelope {
        envelope_id: PrefixedUlid::generate(prefix).map_err(invalid)?,
        topic,
        org_id,
        agency,
        idempotency_key: jcs_sha256_hex(seed).map_err(invalid)?,
        payload_jcs: canonicalize_jcs_string(body).map_err(invalid)?,
        payload_sha256: jcs_sha256_hex(body).map_err(invalid)?,
    })
}

/// Verifies [`HumanActorProof`] (`403` on failure) and builds a canonical FTS StatForm Outbox envelope.
pub fn build_statform_outbox(
    ctx: &TenantCtx,
    approval: Option<&HumanSubmissionApproval<'_>>,
    now: i64,
    filing: (&str, &[PrefixedUlid], Option<&str>),
    pkg: &StatFormPackage,
) -> Result<EaeuOutboxEnvelope, ProblemDetails> {
    let p = verify_human(ctx, approval, now)?;
    let (month, qids, supersedes) = filing;
    if month.trim().is_empty()
        || qids.is_empty()
        || pkg.xml_bytes.is_empty()
        || !pkg.validation_report.valid
    {
        return Err(bad422("statform package must be non-empty and XSD-valid"));
    }
    let sup = supersedes.map(str::trim).filter(|s| !s.is_empty());
    let body = json!({
        "orgId": ctx.org_id,
        "reportingMonth": month.trim(),
        "packageIndex": pkg.package_index,
        "packageCount": pkg.package_count,
        "lineCount": pkg.line_count,
        "schemaId": pkg.validation_report.schema_id,
        "xmlSha256": pkg.sha256_hex,
        "xmlB64": STANDARD.encode(&pkg.xml_bytes),
        "queueIds": qids,
        "supersedesFtsRegNo": sup,
        "approvedBy": p.actor_user_id,
        "approvedAt": p.issued_at_epoch_seconds
    });
    let seed = (&ctx.org_id, TOPIC_FTS_STATFORM, month, &pkg.sha256_hex);
    seal(
        "eae",
        TOPIC_FTS_STATFORM,
        ctx.org_id.clone(),
        None,
        &body,
        &seed,
    )
}

/// Verifies [`HumanActorProof`] (`403` on failure) and builds a canonical KND 1151088 Outbox envelope.
pub fn build_knd1151088_outbox(
    ctx: &TenantCtx,
    approval: Option<&HumanSubmissionApproval<'_>>,
    now: i64,
    policy: &EaeuCompliancePolicy,
    req: &Knd1151088Input,
) -> Result<EaeuOutboxEnvelope, ProblemDetails> {
    let p = verify_human(ctx, approval, now)?;
    let c = policy.normalize_country(&req.country_code)?;
    let vat = req
        .indirect_vat
        .minor_in(req.indirect_tax_base.currency)
        .map_err(bad422)?;
    let bad = req.reporting_month.trim().is_empty() || req.import_statement_ref.trim().is_empty();
    if bad || req.indirect_tax_base.minor <= 0 || vat < 0 {
        return Err(bad422("invalid KND 1151088 submission payload"));
    }
    let body = json!({
        "orgId": ctx.org_id,
        "formKnd": policy.import_knd,
        "reportingMonth": req.reporting_month.trim(),
        "countryIso2": c.iso2,
        "countryOksm": c.oksm,
        "indirectTaxBase": req.indirect_tax_base,
        "indirectVat": req.indirect_vat,
        "dueOn": req.due_on,
        "importStatementRef": req.import_statement_ref.trim(),
        "approvedBy": p.actor_user_id,
        "approvedAt": p.issued_at_epoch_seconds
    });
    let seed = (
        &ctx.org_id,
        TOPIC_KND_1151088,
        &req.reporting_month,
        &req.import_statement_ref,
    );
    seal(
        "imp",
        TOPIC_KND_1151088,
        ctx.org_id.clone(),
        Some(TaxAgency::Fns),
        &body,
        &seed,
    )
}
