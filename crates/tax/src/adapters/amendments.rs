//! Stage a reviewable correction without mutating filed events, returns or ledger rows.
use super::{
    records::{TaxContext, resolve},
    storage::{Row, amount, field, insert, missing},
};
use crate::{
    domain::{
        amendment::{
            AmendmentProposalEngine, FilingSnapshot, FilingState, Reassessment,
            RevokedPackImpactScanner,
        },
        pack::PackData,
    },
    ports::{Param, TaxStorePort},
};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, ProblemDetails, TaxId, TenantCtx,
    canonicalize_jcs_string, domain::temporal::ValidInterval, jcs_sha256_hex,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub(super) struct ProposalRow<'a> {
    pub id: &'a TaxId,
    pub event: &'a str,
    pub lock: &'a str,
    pub pack: &'a str,
    pub original_hash: &'a str,
    pub proposed_hash: &'a str,
}
impl ProposalRow<'_> {
    pub(super) async fn insert(
        self,
        db: &mut impl TaxStorePort,
        org: &str,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        insert(
            db,
            "tax_amendment_proposal",
            vec![
                ("id", self.id.as_str().into()),
                ("org_id", org.into()),
                ("event_id", self.event.into()),
                ("period_lock_id", self.lock.into()),
                ("pack_sha256", self.pack.into()),
                ("rule_snapshot_hash", self.original_hash.into()),
                ("proposed_snapshot_hash", self.proposed_hash.into()),
                ("recorded_at_ms", now.into()),
            ],
        )
        .await
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Adjustment {
    event_id: TaxId,
    proposal_id: TaxId,
    rule_snapshot_hash: String,
    liability_delta: Money,
}
fn digest(s: &str) -> Result<[u8; 32], ProblemDetails> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(s, &mut bytes).map_err(missing)?;
    Ok(bytes)
}

// Signed credits and payments reduce a filing liability. Basis and book-only legs
// stay in the filing evidence but contribute no payable amount.
fn add_leg(total: Money, kind: &str, tax: Money) -> Result<Money, ProblemDetails> {
    match kind {
        "TAX_INPUT" | "TREASURY_PAYMENT" => total.checked_sub(tax),
        "TAX_OUTPUT" | "TAX_ADVANCE" | "TAX_REVERSE_CHARGE" | "TAX_WITHHELD"
        | "TREASURY_LIABILITY" | "PENALTY_ACCRUAL" => total.checked_add(tax),
        "TAX_BASE" | "BOOK_TAX_DIFF_TEMP" | "BOOK_TAX_DIFF_PERM" | "LOSS_CARRYFORWARD"
        | "TURNOVER_BASIS" => Ok(total),
        _ => return Err(missing("unknown stored tax entry classification")),
    }
    .map_err(missing)
}

pub(super) async fn stage(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    code: &str,
    (install, hash, data): (&TaxId, &str, &PackData),
    revoked: Option<&[u8; 32]>,
    now: i64,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let snapshots=db.rows("SELECT s.id,s.pack_sha256,s.rule_snapshot_hash,u.reporting_currency,l.period_end,
        CAST(s.knowledge_cutoff_at AS TEXT) AS cutoff,s.filing_unit_id,s.form_code,s.reporting_period,
        s.input_snapshot_sha256,l.id AS lock_id FROM tax_return_snapshot s
        JOIN tax_filing_unit u ON u.org_id=s.org_id AND u.id=s.filing_unit_id
        JOIN tax_period_lock l ON l.org_id=s.org_id AND l.filing_unit_id=s.filing_unit_id AND l.reporting_period=s.reporting_period
        JOIN tax_pack_install p ON p.org_id=s.org_id AND p.id=s.pack_id AND p.content_sha256=s.pack_sha256
        WHERE s.org_id=$1 AND p.tenant_id=$2 AND u.tenant_id=$2 AND p.pack_code=$3 AND l.lock_status='FILED_LOCKED'
        AND s.base_snapshot_id IS NULL AND s.status IN ('READY_FOR_SIGN','FILED_LOCKED') AND s.knowledge_cutoff_at<=$4
        ORDER BY s.filing_unit_id,s.id", vec![org.into(),ctx.tenant_id.as_str().into(),code.into(),now.into()]).await?;
    let mut seen = std::collections::BTreeSet::new();
    for snapshot in snapshots {
        let unit = field(&snapshot, "filing_unit_id")?;
        db.lock(org, unit).await?;
        let rows=db.rows("SELECT e.id,e.source_doc_id,e.economic_date,e.pack_sha256,e.rule_snapshot_hash,CAST(e.recorded_at_ms AS TEXT) AS recorded FROM tax_event e JOIN tax_return_snapshot s ON s.org_id=e.org_id AND s.id=$3 WHERE e.org_id=$1 AND e.tenant_id=$2 AND e.filing_unit_id=s.filing_unit_id AND e.reporting_period=s.reporting_period AND e.event_status='COMMITTED' AND e.recorded_at_ms<=s.knowledge_cutoff_at AND NOT EXISTS(SELECT 1 FROM tax_event r WHERE r.org_id=e.org_id AND r.reverses_event_id=e.id AND r.recorded_at_ms<=s.knowledge_cutoff_at) ORDER BY e.id",vec![org.into(),ctx.tenant_id.as_str().into(),field(&snapshot,"id")?.into()]).await?;
        let mut adjustments = Vec::new();
        for row in rows {
            let date = BusinessDate::parse(field(&row, "economic_date")?).map_err(missing)?;
            let applicable = data
                .rules
                .iter()
                .any(|r| r.valid_from <= date && r.valid_to.is_none_or(|end| date < end));
            if !applicable && revoked.is_none() {
                continue;
            }
            let zero = Money::zero(
                CurrencyCode::parse(field(&snapshot, "reporting_currency")?).map_err(missing)?,
            );
            let legs=db.rows("SELECT entry_kind,reporting_currency,CAST(reporting_tax_minor AS TEXT) AS minor FROM tax_ledger_entry WHERE org_id=$1 AND event_id=$2 ORDER BY id",vec![org.into(),field(&row,"id")?.into()]).await?;
            let filed_total = legs.iter().try_fold(zero, |sum, leg| {
                let tax = Money::new(
                    amount(leg, "minor")?,
                    CurrencyCode::parse(field(leg, "reporting_currency")?).map_err(missing)?,
                )
                .map_err(missing)?;
                add_leg(sum, field(leg, "entry_kind")?, tax)
            })?;
            let original = FilingSnapshot {
                org_id: ctx.org_id.clone(),
                snapshot_id: TaxId::parse(field(&snapshot, "id")?).map_err(missing)?,
                valid_on: date,
                recorded_at_ms: amount(&row, "recorded")?,
                pack_sha256: digest(field(&row, "pack_sha256")?)?,
                rule_snapshot_hash: digest(field(&row, "rule_snapshot_hash")?)?,
                liability: filed_total,
            };
            let filing = FilingSnapshot {
                valid_on: BusinessDate::parse(field(&snapshot, "period_end")?).map_err(missing)?,
                rule_snapshot_hash: digest(field(&snapshot, "rule_snapshot_hash")?)?,
                pack_sha256: digest(field(&snapshot, "pack_sha256")?)?,
                recorded_at_ms: amount(&snapshot, "cutoff")?,
                ..original.clone()
            };
            let affected = revoked.is_some_and(|digest| {
                RevokedPackImpactScanner::affected(
                    &ctx.org_id,
                    digest,
                    now,
                    std::slice::from_ref(&filing),
                )
                .any(|s| s.snapshot_id == original.snapshot_id)
            });
            if !(affected || applicable)
                || !seen.insert((original.snapshot_id.clone(), field(&row, "id")?.to_owned()))
            {
                continue;
            }
            // An advisory alone opens review without applying a later rate to an earlier period.
            let (rule_hash, revised_total) = if applicable {
                let revised = resolve(
                    db,
                    ctx,
                    &TaxContext {
                        filing_unit_id: TaxId::parse(unit).map_err(missing)?,
                        source_doc_id: DocumentId::parse(field(&row, "source_doc_id")?)
                            .map_err(missing)?,
                    },
                    now,
                )
                .await?;

                if field(&revised.unit, "content_sha256")? != hash && !affected {
                    continue;
                }
                let revised_total = revised.quote.legs.iter().try_fold(zero, |sum, l| {
                    add_leg(sum, l.entry_kind.as_str(), l.reporting_tax)
                })?;
                (revised.quote.rule_snapshot_hash, revised_total)
            } else {
                (field(&row, "rule_snapshot_hash")?.to_owned(), filed_total)
            };
            let reassessed = Reassessment {
                org_id: ctx.org_id.clone(),
                snapshot_id: original.snapshot_id.clone(),
                validity: ValidInterval {
                    valid_from: date,
                    valid_to: Some(date.checked_add_days(1).map_err(missing)?),
                },
                recorded_at_ms: now,
                pack_sha256: digest(hash)?,
                rule_snapshot_hash: digest(&rule_hash)?,
                liability: revised_total,
            };
            if let Some(proposal) = AmendmentProposalEngine::propose(
                FilingState::FiledLocked,
                &original,
                &reassessed,
                now,
            )
            .map_err(missing)?
            {
                let adjustment = Adjustment {
                    event_id: TaxId::parse(field(&row, "id")?).map_err(missing)?,
                    proposal_id: TaxId::generate(),
                    rule_snapshot_hash: rule_hash,
                    liability_delta: proposal.liability_delta,
                };
                ProposalRow {
                    id: &adjustment.proposal_id,
                    event: adjustment.event_id.as_str(),
                    lock: field(&snapshot, "lock_id")?,
                    pack: field(&row, "pack_sha256")?,
                    original_hash: field(&row, "rule_snapshot_hash")?,
                    proposed_hash: &adjustment.rule_snapshot_hash,
                }
                .insert(db, org, now)
                .await?;
                adjustments.push(adjustment);
            }
        }
        if !adjustments.is_empty() {
            draft(db, org, &snapshot, (install, hash, data), &adjustments, now).await?;
        }
    }
    Ok(())
}
async fn draft(
    db: &mut impl TaxStorePort,
    org: &str,
    s: &Row,
    (install, hash, data): (&TaxId, &str, &PackData),
    adjustments: &[Adjustment],
    now: i64,
) -> Result<(), ProblemDetails> {
    let base = field(s, "id")?;
    let code = field(s, "form_code")?;
    let form = data
        .forms
        .get(code)
        .ok_or_else(|| missing("replacement form absent"))?;
    let schema = data
        .schemas
        .get(&form.schema)
        .ok_or_else(|| missing("replacement schema absent"))?;
    let input = serde_json::json!({"baseSnapshotId":base,"baseSnapshotSha256":field(s,"input_snapshot_sha256")?,"adjustments":adjustments});
    let overlays = data
        .parent
        .iter()
        .map(|p| serde_json::json!({"sha256":hash,"baseSha256":p.digest}))
        .collect::<Vec<_>>();
    insert(
        db,
        "tax_return_snapshot",
        vec![
            ("id", TaxId::generate().to_string().into()),
            ("org_id", org.into()),
            ("filing_unit_id", field(s, "filing_unit_id")?.into()),
            ("form_code", code.into()),
            ("reporting_period", field(s, "reporting_period")?.into()),
            ("status", "DRAFT_CHECKED".into()),
            ("cel_critical_refusal_count", 0.into()),
            ("pack_id", install.as_str().into()),
            ("pack_sha256", hash.into()),
            (
                "rule_snapshot_hash",
                jcs_sha256_hex(
                    &adjustments
                        .iter()
                        .map(|a| (&a.event_id, &a.rule_snapshot_hash))
                        .collect::<Vec<_>>(),
                )
                .map_err(missing)?
                .into(),
            ),
            (
                "regional_overlays_jcs",
                canonicalize_jcs_string(&overlays).map_err(missing)?.into(),
            ),
            ("engine_version", env!("CARGO_PKG_VERSION").into()),
            (
                "xsd_sha256",
                hex::encode(Sha256::digest(schema.as_bytes())).into(),
            ),
            (
                "cel_rules_sha256",
                jcs_sha256_hex(&form.controls).map_err(missing)?.into(),
            ),
            ("knowledge_cutoff_at", now.into()),
            (
                "input_snapshot_jcs",
                canonicalize_jcs_string(&input).map_err(missing)?.into(),
            ),
            (
                "input_snapshot_sha256",
                jcs_sha256_hex(&input).map_err(missing)?.into(),
            ),
            ("base_snapshot_id", base.into()),
            ("exported_stale_pack", Param::Bool(false)),
        ],
    )
    .await
}
