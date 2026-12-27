//! Typed command and query selection shared by both production transports.
use super::{events, install, provision, records, returns, storage::missing, thresholds};
pub use crate::ports::contracts::InstallRequest;
use crate::ports::contracts::Reverse;
use crate::{
    domain::{
        pack::Archive,
        return_inputs::{ClassifiedReturnRequest, classify_return_request},
    },
    ports::{CountryTaxPackRunner, TaxStorePort},
};
use aifina_core::{ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string};
use serde::{Deserialize, de::DeserializeOwned};
/// Registered ability for each tax write operation.
pub fn command_ability(k: &str) -> Option<&'static str> {
    match k {
        "tax.regcontent.apply_bundle" => Some("tax.regcontent.manage"),
        "tax.install_pack" => Some("studio.package.publish_prod"),
        "tax.provision_filing_unit" | "tax.commit" | "tax.reverse" | "tax.compile_return" => {
            Some("tax.calculation.run")
        }
        _ => None,
    }
}
/// Registered ability for each tax query.
pub fn query_ability(k: &str) -> Option<&'static str> {
    matches!(
        k,
        "tax.quote"
            | "tax.evaluate_thresholds"
            | "tax.amendment_proposals"
            | "tax.preview_pack_impact"
    )
    .then_some("tax.register.read")
}
/// Authorize read-only pack impact preview for either reader (`tax.register.read`) or
/// regulatory content administrator (`tax.regcontent.manage`).
pub fn authorize_preview(ctx: &TenantCtx, standalone: bool) -> Result<(), ProblemDetails> {
    authorize(ctx, Some("tax.register.read"), standalone)
        .or_else(|_| authorize(ctx, Some("tax.regcontent.manage"), standalone))
}
/// Check the verified active role on direct transports before touching tenant facts.
pub fn authorize(
    ctx: &TenantCtx,
    ability: Option<&str>,
    standalone: bool,
) -> Result<(), ProblemDetails> {
    if standalone && ctx.active_role_id == "standalone_owner" {
        return Ok(());
    }
    let persona = aifina_authz::PersonaId::parse(&ctx.active_role_id);
    if let Some((persona, spec)) = persona.zip(ability.and_then(aifina_authz::lookup_ability))
        && persona.spec().ability_mask.contains_bit(spec.bit_index)
    {
        return Ok(());
    }
    let detail = match ability {
        Some(ability) => format!("role lacks capability {ability}"),
        None => "role lacks capability".to_owned(),
    };
    Err(ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403))
}
fn parse<T: DeserializeOwned>(s: &str) -> Result<T, ProblemDetails> {
    serde_json::from_str(s).map_err(missing)
}
/// Load archives, validate XML and instantiate digest-pinned components outside the domain.
pub trait PackHost {
    /// Concrete component instance.
    type Runner: CountryTaxPackRunner;
    /// Read bounded data archive.
    fn archive(&self, req: &InstallRequest) -> Result<Archive, ProblemDetails>;
    /// Worker-validated XML.
    fn validate(&self, name: &str, xsd: &str, xml: &[u8]) -> Result<(), ProblemDetails>;
    /// Load digest-checked component.
    fn component(
        &self,
        module: &[u8],
        digest: &str,
        org: &str,
        now: i64,
    ) -> Result<Self::Runner, ProblemDetails>;
}
/// Bind a verified tenant to the organization before fetching a cached or new result.
pub async fn verify_org(db: &mut impl TaxStorePort, ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    db.verify_org(ctx).await
}
/// Select one write after the transport has checked capabilities and reserved the idempotency key.
pub async fn command(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    key: &str,
    payload: &str,
    idempotency: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    command_with_return_gate(db, host, ctx, key, payload, idempotency, now, true).await
}

/// Select one write with an explicit return-contract rollback gate for `"tax.compile_return"`.
///
/// When `allow_legacy_new_compile` is `false`, fresh legacy `v1` return compilations are rejected
/// (`422 aifina.tax.legacy_return_contract_blocked`) while historical `LegacyReplay` and bound `v2`
/// requests continue to run.
#[expect(
    clippy::too_many_arguments,
    reason = "extends dispatch::command with explicit rollback gate"
)]
pub async fn command_with_return_gate(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    key: &str,
    payload: &str,
    idempotency: &str,
    now: i64,
    allow_legacy_new_compile: bool,
) -> Result<String, ProblemDetails> {
    verify_org(db, ctx).await?;
    let result = match key {
        "tax.install_pack" | "tax.regcontent.apply_bundle" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Import {
                bundle: InstallRequest,
                evidence: crate::application::evidence::SignedEvidence,
            }
            let (req, evidence) = if key == "tax.regcontent.apply_bundle" {
                aifina_core::scan_json_strict(payload.as_bytes()).map_err(missing)?;
                match parse::<InstallRequest>(payload) {
                    Ok(req) => (req, None),
                    Err(_) => {
                        let pair: Import = parse(payload)?;
                        (pair.bundle, Some(pair.evidence))
                    }
                }
            } else {
                (parse(payload)?, None)
            };
            canonicalize_jcs_string(
                &install::install_import(
                    db,
                    ctx,
                    host.archive(&req)?,
                    (&req.metadata, &req.target),
                    evidence.as_ref().map(|e| (&req, e)),
                    now,
                    |n, s, x| host.validate(n, s, x),
                )
                .await?,
            )
        }
        "tax.provision_filing_unit" => {
            let id = provision::provision(db, ctx, &parse(payload)?, now).await?;
            canonicalize_jcs_string(&serde_json::json!({"aggregateId":id}))
        }
        "tax.commit" => {
            let req: crate::application::engine::CommitRequest = parse(payload)?;
            canonicalize_jcs_string(
                &events::commit(
                    db,
                    ctx,
                    &req.input,
                    idempotency,
                    req.reporting_period.as_deref(),
                    now,
                )
                .await?,
            )
        }
        "tax.reverse" => canonicalize_jcs_string(
            &events::reverse(
                db,
                ctx,
                &parse::<Reverse>(payload)?.event_id,
                idempotency,
                now,
            )
            .await?,
        ),
        "tax.compile_return" => match classify_return_request(payload, allow_legacy_new_compile)? {
            ClassifiedReturnRequest::V2(bundle) => canonicalize_jcs_string(
                &returns::compile_bound(
                    db,
                    ctx,
                    &bundle,
                    now,
                    |b, d| host.component(b, d, ctx.org_id.as_str(), now),
                    |n, s, x| host.validate(n, s, x),
                )
                .await?,
            ),
            ClassifiedReturnRequest::LegacyReplay(req)
            | ClassifiedReturnRequest::LegacyFresh(req) => canonicalize_jcs_string(
                &returns::compile(
                    db,
                    ctx,
                    &req,
                    now,
                    |b, d| host.component(b, d, ctx.org_id.as_str(), now),
                    |n, s, x| host.validate(n, s, x),
                )
                .await?,
            ),
        },
        _ => return Err(missing("unknown tax command")),
    };
    result.map_err(missing)
}
/// Read a tax view using the transaction's stable knowledge cutoff.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    payload: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    verify_org(db, ctx).await?;
    match key {
        "tax.quote" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct HistoricalQuote {
                filing_unit_id: TaxId,
                source_doc_id: aifina_core::DocumentId,
                knowledge_cutoff_at: Option<i64>,
            }
            let req: HistoricalQuote = parse(payload)?;
            let cutoff = req.knowledge_cutoff_at.unwrap_or(now);
            if cutoff > now {
                return Err(missing("knowledge cutoff exceeds server time"));
            }
            canonicalize_jcs_string(
                &records::quote_document(
                    db,
                    ctx,
                    &records::TaxContext {
                        filing_unit_id: req.filing_unit_id,
                        source_doc_id: req.source_doc_id,
                    },
                    cutoff,
                )
                .await?,
            )
        }
        "tax.amendment_proposals" => {
            let req: Reverse = parse(payload)?;
            let rows = db.rows("SELECT p.id,p.pack_sha256,p.rule_snapshot_hash,p.proposed_snapshot_hash FROM tax_amendment_proposal p JOIN tax_event e ON e.org_id=p.org_id AND e.id=p.event_id WHERE p.org_id=$1 AND e.tenant_id=$2 AND p.event_id=$3 ORDER BY p.recorded_at_ms,p.id", vec![ctx.org_id.as_str().into(),ctx.tenant_id.as_str().into(),req.event_id.as_str().into()]).await?;
            canonicalize_jcs_string(&rows)
        }
        "tax.evaluate_thresholds" => canonicalize_jcs_string(
            &thresholds::evaluate(db, ctx, thresholds::as_of(payload)?).await?,
        ),
        "tax.preview_pack_impact" => canonicalize_jcs_string(
            &super::pack_impact::preview_pack_impact(db, ctx, &parse(payload)?).await?,
        ),
        _ => return Err(missing("unknown tax view")),
    }
    .map_err(missing)
}
/// Translate persisted refusals only for their own operation, including receipt replay.
pub fn check_receipt(command: &str, raw: &str) -> Result<(), ProblemDetails> {
    let receipt: serde_json::Value = parse(raw)?;
    check_receipt_outcome(command, receipt.get("outcome").and_then(|v| v.as_str()))
}

/// Classify the outcome of an already decoded command receipt with the same refusal codes.
pub fn check_receipt_outcome(command: &str, outcome: Option<&str>) -> Result<(), ProblemDetails> {
    let code = match (command, outcome) {
        ("tax.install_pack" | "tax.regcontent.apply_bundle", Some("GoldenRefused")) => {
            "aifina.tax.atcp_golden_dry_run_failed"
        }
        ("tax.compile_return", Some("CriticalRefused" | "CRITICAL_REFUSED")) => {
            "aifina.tax.ks_critical_refusal"
        }
        _ => return Ok(()),
    };
    Err(
        aifina_core::problem_from_code(code, "refusal recorded in the tax audit log")
            .with_status(422),
    )
}

#[cfg(test)]
mod tests {
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};

    use super::*;

    fn ctx(role: &str) -> TenantCtx {
        TenantCtx {
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::generate(),
            session_id: SessionId::generate(),
            active_role_id: role.to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    #[test]
    fn refusal_names_the_missing_capability() -> Result<(), String> {
        let owner = ctx("owner");
        let missing = authorize(&owner, Some("ledger.coa.manage"), false)
            .err()
            .ok_or("owner must not manage the chart")?;
        if missing.code != "aifina.authz.access_denied"
            || missing.detail != "role lacks capability ledger.coa.manage"
        {
            return Err(format!("{}: {}", missing.code, missing.detail));
        }
        authorize(&owner, Some("tax.register.read"), false)
            .map_err(|e| format!("{}: {}", e.code, e.detail))?;
        authorize(&ctx("chief_accountant"), Some("ledger.coa.manage"), false)
            .map_err(|e| format!("{}: {}", e.code, e.detail))?;
        Ok(())
    }
}
