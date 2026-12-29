//! Install with a durable negative outcome after rolling back the staged golden run.
use super::storage::{field, insert, missing, one};
pub use crate::ports::contracts::InstallReceipt;
use crate::{
    application::{
        activation::{check_overlay, requires_install},
        evidence::SignedEvidence,
        trust::{BundleMetadata, TrustState},
    },
    domain::{
        pack::Archive,
        pack_impact::{UpdateEntitlement, classify_subscription},
    },
    ports::{Param, TaxStorePort, contracts::InstallRequest},
};
use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
/// Structured update-channel entitlement evaluated independently of norm applicability.
pub async fn subscription_entitlement(
    db: &mut impl TaxStorePort,
    org: &str,
    channel: &str,
    now: i64,
) -> Result<UpdateEntitlement, ProblemDetails> {
    let rows=db.rows("SELECT s.signed_envelope_jcs FROM lic_scope_state s JOIN lic_org_scope_binding b ON b.scope_key=s.scope_key WHERE b.org_id=$1 AND NOT s.tamper_detected",vec![org.into()]).await?;
    let Some(row) = rows.first() else {
        return Ok(UpdateEntitlement::MissingSubscription);
    };
    let env: serde_json::Value =
        serde_json::from_str(field(row, "signed_envelope_jcs")?).map_err(missing)?;
    let plane = &env["payload"]["planeBRegcontent"];
    let until = plane["updatesUntil"]
        .as_str()
        .ok_or_else(|| missing("subscription cutoff"))?
        .parse::<jiff::Timestamp>()
        .map_err(missing)?
        .as_millisecond();
    let channels: Option<Vec<String>> = plane["channels"].as_array().map(|a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    });
    Ok(classify_subscription(
        Some(until),
        channels.as_deref(),
        channel,
        now,
    ))
}
/// Whether this organization may acquire a new pack on the named channel.
pub async fn subscribed(
    db: &mut impl TaxStorePort,
    org: &str,
    channel: &str,
    now: i64,
) -> Result<bool, ProblemDetails> {
    Ok(subscription_entitlement(db, org, channel, now)
        .await?
        .is_entitled())
}
/// Verified preview basis checked before mutating pack installations or rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallBasisExpectation {
    /// Expected active digest of the target package prior to install (`None` = unconstrained).
    pub expected_active_sha256: Option<String>,
    /// Expected active parent digest for `regional_overlay` (`None` = unconstrained).
    pub expected_parent_sha256: Option<String>,
}

/// Import one external target after checking an optional preview basis expectation.
#[expect(
    clippy::too_many_arguments,
    reason = "preserves install entry point with explicit basis expectation"
)]
pub async fn install_with_basis(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    archive: Archive,
    metadata: &BundleMetadata,
    target: &str,
    basis: InstallBasisExpectation,
    now: i64,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<InstallReceipt, ProblemDetails> {
    install_import_inner(
        db,
        ctx,
        archive,
        (metadata, target),
        None,
        basis,
        now,
        validate,
    )
    .await
}

/// Import one external target on the command's current writer transaction.
pub async fn install(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    archive: Archive,
    metadata: &BundleMetadata,
    target: &str,
    now: i64,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<InstallReceipt, ProblemDetails> {
    install_import(db, ctx, archive, (metadata, target), None, now, validate).await
}

pub(super) async fn install_import(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    archive: Archive,
    (metadata, name): (&BundleMetadata, &str),
    evidence: Option<(&InstallRequest, &SignedEvidence)>,
    now: i64,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<InstallReceipt, ProblemDetails> {
    install_import_inner(
        db,
        ctx,
        archive,
        (metadata, name),
        evidence,
        InstallBasisExpectation::default(),
        now,
        validate,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "shares one serialized install path with optional basis expectation"
)]
async fn install_import_inner(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    archive: Archive,
    (metadata, name): (&BundleMetadata, &str),
    evidence: Option<(&InstallRequest, &SignedEvidence)>,
    basis: InstallBasisExpectation,
    now: i64,
    validate: impl Fn(&str, &str, &[u8]) -> Result<(), ProblemDetails>,
) -> Result<InstallReceipt, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let manifest: crate::domain::pack::Manifest =
        serde_json::from_slice(&archive.manifest).map_err(missing)?;
    let code = manifest.pack_id.as_str();
    // Metadata rollback protection spans all packages authorized by this root.
    db.lock(org, "tax.install").await?;
    let hash = hex::encode(Sha256::digest(&archive.bytes));
    let module_hash = archive
        .module
        .as_ref()
        .map(|b| hex::encode(Sha256::digest(b)));
    if module_hash != manifest.wasm_module_sha256 {
        return Err(missing("companion component digest mismatch"));
    }
    let current=db.rows("SELECT id,semver,content_sha256 FROM tax_pack_install WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",vec![org.into(),code.into()]).await?;
    let version = current
        .first()
        .map(|r| Version::parse(field(r, "semver")?).map_err(missing))
        .transpose()?;
    let previous = version.as_ref().zip(
        current
            .first()
            .and_then(|r| r.get("content_sha256"))
            .map(String::as_str),
    );
    if let Some(expected) = basis.expected_active_sha256.as_deref()
        && previous.map(|(_, d)| d) != Some(expected)
        && previous.map(|(_, d)| d) != Some(hash.as_str())
    {
        return Err(ProblemDetails::from_code(
            "aifina.tax.install_basis_changed",
            "active package digest changed since impact preview",
        )
        .with_status(409));
    }
    let install = requires_install(
        previous,
        &manifest.version,
        &hash,
        &manifest.min_sdk_version,
        &Version::parse(env!("CARGO_PKG_VERSION")).map_err(missing)?,
    )?;
    // Only the external catalog publisher can change this root or the registered package digest.
    let published=one(db,"SELECT id,CAST(signature_meta AS TEXT) AS signature_meta FROM regc_package WHERE manifest_hash=$1",vec![hash.as_str().into()]).await?;
    let meta: serde_json::Value =
        serde_json::from_str(field(&published, "signature_meta")?).map_err(missing)?;
    let anchor = meta["trustedRootJcs"]
        .as_str()
        .ok_or_else(|| missing("no external trust anchor"))?;
    let states=db.rows("SELECT trust_state_jcs FROM tax_pack_install WHERE org_id=$1 ORDER BY installed_at_ms DESC,id DESC LIMIT 1",vec![org.into()]).await?;
    let state: TrustState = if let Some(row) = states.first() {
        serde_json::from_str(field(row, "trust_state_jcs")?).map_err(missing)?
    } else {
        TrustState::from_anchor(anchor)?
    };
    // Anchor elapsed time once per host process. The persisted watermark survives process restarts.
    static CLOCK: std::sync::OnceLock<(std::time::Instant, i64)> = std::sync::OnceLock::new();
    let observed = jiff::Timestamp::now().as_millisecond();
    let (start, wall) = CLOCK.get_or_init(|| (std::time::Instant::now(), observed));
    let floor = wall.saturating_add(i64::try_from(start.elapsed().as_millis()).map_err(missing)?);
    if observed.max(floor) < state.max_observed_utc {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "trusted time regressed",
        )
        .with_status(403));
    }
    // A redelivery includes its original root path. Only an already-installed,
    // proof-matched bundle may reuse the durable successor root.
    let mut replay;
    let metadata = if !install && evidence.is_some() && state.ends_at_current_root(metadata) {
        replay = metadata.clone();
        replay.roots.clear();
        &replay
    } else {
        metadata
    };
    let (next, target) = state.verify_target(
        metadata,
        observed.max(floor),
        u64::try_from(floor.saturating_sub(state.max_observed_utc).max(0)).map_err(missing)?,
        name,
        &archive.bytes,
        &archive.manifest,
        &archive.signature,
    )?;
    let publication = target.authenticate(&ctx.org_id, evidence)?;
    if !install {
        if let Some(p) = publication {
            super::regcloud::persist_publication(&p, db, org, &hash, now, false).await?;
        }
        let id = TaxId::parse(field(&current[0], "id")?).map_err(missing)?;
        return Ok(InstallReceipt {
            aggregate_id: id,
            outcome: "NoopAlreadyInstalled".into(),
        });
    }
    if let Some(refusal) = subscription_entitlement(db, org, &manifest.channel, now)
        .await?
        .refusal_problem()
    {
        return Err(refusal);
    }
    let data = match manifest.pack_kind.as_str() {
        "regional_overlay" => {
            let parent_code = manifest.parent_base_pack_id.as_deref().ok_or_else(|| {
                ProblemDetails::from_code("aifina.tax.overlay_parent_missing", "missing parent")
                    .with_status(422)
            })?;
            let parent_rows = db
                .rows(
                    "SELECT id,semver,manifest_jcs,pack_data_jcs,content_sha256 FROM tax_pack_install WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",
                    vec![org.into(), parent_code.into()],
                )
                .await?;
            let parent = parent_rows.into_iter().next().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.tax.overlay_parent_missing",
                    format!("active parent pack `{parent_code}` not found"),
                )
                .with_status(422)
            })?;
            let base: crate::domain::pack::Manifest =
                serde_json::from_str(field(&parent, "manifest_jcs")?).map_err(missing)?;
            if let Some(expected_parent) = basis.expected_parent_sha256.as_deref()
                && field(&parent, "content_sha256")? != expected_parent
            {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.overlay_parent_changed",
                    "active parent pack digest changed since impact preview",
                )
                .with_status(409));
            }
            if base.pack_kind != "federal_base" {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.overlay_parent_invalid",
                    "overlay parent must be a federal_base pack",
                )
                .with_status(422));
            }
            if base.jurisdiction != manifest.jurisdiction {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.pack_scope_mismatch",
                    format!(
                        "overlay jurisdiction `{}` does not match parent `{}`",
                        manifest.jurisdiction, base.jurisdiction
                    ),
                )
                .with_status(422));
            }
            if manifest.wasm_module_sha256.is_some() {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.overlay_component_forbidden",
                    "regional overlay must not attach a companion component",
                )
                .with_status(422));
            }
            let req = manifest
                .parent_base_version_range
                .as_deref()
                .ok_or_else(|| missing("missing parent range"))?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(", ");
            check_overlay(
                &base.version,
                &VersionReq::parse(&req).map_err(missing)?,
                &base.extension_slots,
                &manifest.populated_slots,
            )?;
            archive.compose(
                &manifest,
                serde_json::from_str(field(&parent, "pack_data_jcs")?).map_err(missing)?,
                crate::domain::pack::ParentPack {
                    install_id: TaxId::parse(field(&parent, "id")?).map_err(missing)?,
                    digest: field(&parent, "content_sha256")?.to_owned(),
                    component_digest: base.wasm_module_sha256,
                },
            )?
        }
        "federal_base" if manifest.populated_slots.is_empty() => archive.parse()?.1,
        _ => return Err(missing("invalid pack kind or slots")),
    };
    let jur = one(
        db,
        "SELECT id FROM tax_jurisdiction WHERE iso_code=$1 AND valid_to IS NULL",
        vec![manifest.jurisdiction.as_str().into()],
    )
    .await?;
    let jur = field(&jur, "id")?;
    let id = TaxId::generate();
    let ver = manifest.version.to_string();
    db.execute("SAVEPOINT sp_atcp_golden", vec![]).await?;
    let mut fields = vec![
        ("id", id.as_str().into()),
        ("org_id", org.into()),
        ("tenant_id", ctx.tenant_id.as_str().into()),
        ("pack_code", code.into()),
        ("jurisdiction_id", jur.into()),
        ("semver", ver.as_str().into()),
        ("content_sha256", hash.as_str().into()),
        (
            "signature_ed25519",
            STANDARD.encode(&archive.signature).into(),
        ),
        ("status", "STAGED".into()),
        ("installed_at_ms", now.into()),
        ("package_id", field(&published, "id")?.into()),
        (
            "manifest_jcs",
            std::str::from_utf8(&archive.manifest)
                .map_err(missing)?
                .into(),
        ),
        (
            "trust_state_jcs",
            canonicalize_jcs_string(&next).map_err(missing)?.into(),
        ),
        (
            "pack_data_jcs",
            canonicalize_jcs_string(&data).map_err(missing)?.into(),
        ),
        ("pack_bytes", Param::Bytes(archive.bytes.clone())),
    ];
    if let Some(module) = &archive.module {
        fields.push(("module_bytes", Param::Bytes(module.clone())))
    }
    insert(db, "tax_pack_install", fields).await?;
    let mut rules = BTreeMap::new();
    for rule in &data.rules {
        let rid = TaxId::generate();
        let k = format!("{code}/{}", rule.rule_code);
        let mut fields = vec![
            ("id", rid.as_str().into()),
            ("org_id", org.into()),
            ("created_at", now.into()),
            ("rule_code", rule.rule_code.as_str().into()),
            ("rule_key", k.as_str().into()),
            ("tax_code", rule.rule_code.as_str().into()),
            ("jurisdiction_id", jur.into()),
            ("recorded_at", now.into()),
            ("recorded_at_ms", now.into()),
            ("rule_kind", "RATE".into()),
            ("applicability", "all".into()),
            ("date_basis", "economic_date".into()),
            ("rate_num", rule.rate_num.into()),
            ("rate_den", rule.rate_den.into()),
            (
                "rounding_mode",
                serde_json::to_value(rule.rounding_mode)
                    .map_err(missing)?
                    .as_str()
                    .ok_or_else(|| missing("rounding"))?
                    .into(),
            ),
            ("priority", 100.into()),
            ("legal_source_id", rid.as_str().into()),
            ("legal_source_ref", rule.legal_source_ref.as_str().into()),
            ("content_package_id", field(&published, "id")?.into()),
            ("pack_install_id", id.as_str().into()),
            ("valid_from", rule.valid_from.to_string().into()),
            ("condition_cel", rule.condition_cel.as_str().into()),
            (
                "rule_jcs",
                canonicalize_jcs_string(rule).map_err(missing)?.into(),
            ),
            (
                "repartition_json",
                Param::Json(canonicalize_jcs_string(&rule.repartition).map_err(missing)?),
            ),
            (
                "gl_account_code",
                data.accounts
                    .get(&rule.gl_role)
                    .ok_or_else(|| missing("account role"))?
                    .as_str()
                    .into(),
            ),
        ];
        if let Some(to) = rule.valid_to {
            fields.push(("valid_to", to.to_string().into()))
        }
        super::intervals::supersede(db, org, &k, &rid, rule, now).await?;
        if let Some(m) = rule.minimum {
            fields.push(("min_amount_minor", m.minor.into()));
        }
        if let Some(m) = rule.maximum {
            fields.push(("max_amount_minor", m.minor.into()));
        }
        insert(db, "tax_rule", fields).await?;
        rules.insert(rid, rule.clone());
    }
    let passed = archive.golden(&rules, &validate).is_ok();
    if !passed {
        db.execute("ROLLBACK TO SAVEPOINT sp_atcp_golden", vec![])
            .await?;
    }
    db.execute("RELEASE SAVEPOINT sp_atcp_golden", vec![])
        .await?;
    let log = TaxId::generate();
    insert(
        db,
        "tax_pack_apply_log",
        vec![
            ("id", log.as_str().into()),
            ("org_id", org.into()),
            ("pack_code", code.into()),
            ("semver", ver.into()),
            ("content_sha256", hash.as_str().into()),
            ("golden_passed", Param::Bool(passed)),
            ("recorded_at_ms", now.into()),
        ],
    )
    .await?;
    if !passed {
        return Ok(InstallReceipt {
            aggregate_id: log,
            outcome: "GoldenRefused".into(),
        });
    }
    db.execute("UPDATE tax_pack_install SET status='SUPERSEDED' WHERE org_id=$1 AND pack_code=$2 AND status='ACTIVE'",vec![org.into(),code.into()]).await?;
    db.execute(
        "UPDATE tax_pack_install SET status='ACTIVE',activated_at_ms=$3 WHERE org_id=$1 AND id=$2",
        vec![org.into(), id.as_str().into(), now.into()],
    )
    .await?;
    if let Some(p) = publication {
        super::regcloud::persist_publication(&p, db, org, &hash, now, true).await?;
    }
    if previous.is_some() {
        super::amendments::stage(
            db,
            ctx,
            code,
            (&id, &hash, &data),
            target.revoked.as_ref(),
            now,
        )
        .await?;
    }
    Ok(InstallReceipt {
        aggregate_id: id,
        outcome: "Activated".into(),
    })
}
