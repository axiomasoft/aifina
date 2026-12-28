use super::{
    service::{self, Service},
    *,
};
use aifina_bridges::finbridge::{
    AccountBasisSummary, BalanceEffect, BalanceRow, BalanceSide, DeliveryRecord,
    DonorExposureBasis, ExplainedAdjustment, ExposureKind, FactType, OpenExposureBasis,
    ReconciliationRuleVersion, SignedCheckpoint, SignedDelivery, ThreeWayReconciliation,
    ThreeWayStatus, assess_legacy_receipt, compare_three_way, reconcile,
};
use aifina_core::{CurrencyCode, WireMoney, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandReceipt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

/// Schema version tag stored with every versioned three-way reconciliation receipt.
pub const THREE_WAY_SCHEMA_VERSION: &str = "finbridge.three_way_recon.v1";

/// Russian status label used by legacy two-sum receipts.
pub const LEGACY_TWO_OF_THREE_LABEL: &str = "Проверены две суммы из трёх";

fn status_code(status: ThreeWayStatus) -> &'static str {
    match status {
        ThreeWayStatus::IncompleteTwoOfThree => "INCOMPLETE_TWO_OF_THREE",
        ThreeWayStatus::UnverifiedRulePending => "UNVERIFIED_RULE_PENDING",
        ThreeWayStatus::Verified => "VERIFIED",
        ThreeWayStatus::DriftDetected => "DRIFT_DETECTED",
    }
}

pub(super) fn completeness_label(status: ThreeWayStatus) -> &'static str {
    match status {
        ThreeWayStatus::IncompleteTwoOfThree => LEGACY_TWO_OF_THREE_LABEL,
        ThreeWayStatus::UnverifiedRulePending => "Не проверено",
        ThreeWayStatus::Verified => "Сверено",
        ThreeWayStatus::DriftDetected => "Есть расхождения",
    }
}

fn kind_code(kind: ExposureKind) -> &'static str {
    match kind {
        ExposureKind::OverCapture => "OVER_CAPTURE",
        ExposureKind::OverRefund => "OVER_REFUND",
        ExposureKind::DiscrepancyShortage => "DISCREPANCY_SHORTAGE",
        ExposureKind::DiscrepancyExcess => "DISCREPANCY_EXCESS",
    }
}

fn side_code(side: BalanceSide) -> &'static str {
    match side {
        BalanceSide::Receivables => "RECEIVABLES",
        BalanceSide::UnappliedCash => "UNAPPLIED_CASH",
    }
}

/// Persisted exposure basis derived from local sealed journal lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredExposureBasis {
    /// Source fact owning the open exposure item.
    pub source_fact_ref: String,
    /// Inclusive source stream cursor (decimal string).
    pub cursor: String,
    /// Exposure classification code.
    pub kind: String,
    /// Account-76 subaccount carrying the exposure.
    pub account: String,
    /// Signed exposure amount in minor units (decimal string).
    pub amount: String,
}

/// Persisted explained 62<->76 adjustment linking raw GL and comparable balances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredAdjustment {
    /// Source fact carrying the reclassification posting.
    pub source_fact_ref: String,
    /// Inclusive source stream cursor (decimal string).
    pub cursor: String,
    /// Debited account code.
    pub debit_account: String,
    /// Credited account code.
    pub credit_account: String,
    /// Adjusted account-62 side code.
    pub side: String,
    /// Signed minor-unit adjustment (decimal string).
    pub amount: String,
    /// Linked account-76 exposure classification code.
    pub exposure_kind: String,
}

/// Persisted donor open exposure item included in the comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredDonorExposure {
    /// Source fact owning the exposure item.
    pub source_fact_ref: String,
    /// Exposure classification code.
    pub kind: String,
    /// Signed donor amount in minor units (decimal string).
    pub amount: String,
}

/// Persisted per-basis mismatch computed as `local - donor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredExposureDiff {
    /// Source fact owning the mismatched item.
    pub source_fact_ref: String,
    /// Exposure classification code.
    pub kind: String,
    /// Signed local exposure amount (decimal string).
    pub local_amount: String,
    /// Signed donor exposure amount (decimal string).
    pub donor_amount: String,
    /// Signed difference `local - donor` (decimal string).
    pub delta: String,
}

/// Immutable versioned three-way reconciliation payload stored in `org_setting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreeWayReceiptRecord {
    /// Schema identifier (`finbridge.three_way_recon.v1`).
    pub schema_version: String,
    /// Reconciliation rule version used to evaluate this snapshot.
    pub rule_version: String,
    /// Whether the methodologist explicitly approved this rule version.
    pub methodologist_approved: bool,
    /// Reporting currency verified across all totals and bases.
    pub currency: CurrencyCode,
    /// Inclusive cutoff cursor H (decimal string).
    pub cutoff_cursor: String,
    /// Local effects version at reconciliation time (decimal string).
    pub effect_version: String,
    /// Comparable local 62.01 minus donor open receivables (decimal string).
    pub delta_receivables: String,
    /// Comparable local 62.02 minus donor unapplied cash (decimal string).
    pub delta_unapplied_cash: String,
    /// Local open exposures minus donor total (`None` for incomplete 2/3).
    pub delta_exposures: Option<String>,
    /// Sum of independently reconstructed local open exposures (decimal string).
    pub local_open_exposures_total: String,
    /// Donor aggregate open exposures (`None` for incomplete 2/3).
    pub donor_open_exposures_total: Option<String>,
    /// True when itemized exposure bases were compared individually.
    pub itemized_checked: bool,
    /// Independently reconstructed local open exposure items.
    pub local_exposures: Vec<StoredExposureBasis>,
    /// Explained 62<->76 reclassifications linking raw GL to comparable balances.
    pub adjustments: Vec<StoredAdjustment>,
    /// Donor itemized open exposure bases when supplied.
    pub donor_exposures: Option<Vec<StoredDonorExposure>>,
    /// Non-zero per-basis differences (`local - donor`).
    pub exposure_diffs: Vec<StoredExposureDiff>,
    /// Machine status code (`VERIFIED`, `DRIFT_DETECTED`, `INCOMPLETE_TWO_OF_THREE`, ...).
    pub status: String,
    /// Localized completeness/outcome label.
    pub completeness_label: String,
    /// Strictly true only for an approved, drift-free, complete three-way check.
    pub cutover_allowed: bool,
    /// Evaluation timestamp in UTC milliseconds (decimal string).
    pub checked_at_utc_ms: String,
}

impl ThreeWayReceiptRecord {
    /// Build a versioned payload from an independent local summary and comparison result.
    fn from_result(
        version: i64,
        local: &AccountBasisSummary,
        donor_open_exposures: Option<WireMoney>,
        donor_items: Option<&[DonorExposureBasis]>,
        three_way: &ThreeWayReconciliation,
        checked_ms: i64,
    ) -> Result<Self> {
        let donor_total = donor_open_exposures
            .map(|m| m.minor_in(local.currency).map(|v| v.to_string()))
            .transpose()
            .map_err(invalid)?;
        let donor_exposures = donor_items
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        Ok(StoredDonorExposure {
                            source_fact_ref: item.source_fact_ref.clone(),
                            kind: kind_code(item.kind).into(),
                            amount: item.amount.minor_in(local.currency)?.to_string(),
                        })
                    })
                    .collect::<std::result::Result<Vec<_>, aifina_core::MoneyError>>()
            })
            .transpose()
            .map_err(invalid)?;
        Ok(Self {
            schema_version: THREE_WAY_SCHEMA_VERSION.into(),
            rule_version: three_way.rule.version.clone(),
            methodologist_approved: three_way.rule.methodologist_approved,
            currency: three_way.currency,
            cutoff_cursor: three_way.cutoff_cursor.to_string(),
            effect_version: version.to_string(),
            delta_receivables: three_way.delta_receivables.to_string(),
            delta_unapplied_cash: three_way.delta_unapplied_cash.to_string(),
            delta_exposures: three_way.delta_exposures.map(|v| v.to_string()),
            local_open_exposures_total: local.open_exposures_total.to_string(),
            donor_open_exposures_total: donor_total,
            itemized_checked: three_way.itemized_checked,
            local_exposures: local
                .open_exposures
                .iter()
                .map(|item| StoredExposureBasis {
                    source_fact_ref: item.source_fact_ref.clone(),
                    cursor: item.cursor.to_string(),
                    kind: kind_code(item.kind).into(),
                    account: item.account.into(),
                    amount: item.amount.to_string(),
                })
                .collect(),
            adjustments: local
                .adjustments
                .iter()
                .map(|adj| StoredAdjustment {
                    source_fact_ref: adj.source_fact_ref.clone(),
                    cursor: adj.cursor.to_string(),
                    debit_account: adj.debit_account.into(),
                    credit_account: adj.credit_account.into(),
                    side: side_code(adj.side).into(),
                    amount: adj.amount.to_string(),
                    exposure_kind: kind_code(adj.exposure_kind).into(),
                })
                .collect(),
            donor_exposures,
            exposure_diffs: three_way
                .exposure_diffs
                .iter()
                .map(|diff| StoredExposureDiff {
                    source_fact_ref: diff.source_fact_ref.clone(),
                    kind: kind_code(diff.kind).into(),
                    local_amount: diff.local_amount.to_string(),
                    donor_amount: diff.donor_amount.to_string(),
                    delta: diff.delta.to_string(),
                })
                .collect(),
            status: status_code(three_way.status).into(),
            completeness_label: completeness_label(three_way.status).into(),
            cutover_allowed: three_way.status.cutover_allowed(),
            checked_at_utc_ms: checked_ms.to_string(),
        })
    }
}

/// Decoded reconciliation receipt preserving legacy two-check rows as immutable 2/3 records.
#[derive(Debug, Clone)]
pub enum StoredReconciliationReceipt {
    /// Historical receipt without a third check; never authorizes cutover.
    LegacyTwoOfThree {
        /// Identifier of the immutable `finbridge_acc62_recon` row.
        recon_id: String,
        /// Raw stored columns.
        row: Row,
        /// Always `ThreeWayStatus::IncompleteTwoOfThree`.
        status: ThreeWayStatus,
        /// Human-readable label (`Проверены две суммы из трёх`).
        completeness_label: &'static str,
    },
    /// Versioned three-way receipt with rule metadata and exposure basis references.
    ThreeWay {
        /// Identifier of the immutable `finbridge_acc62_recon` row.
        recon_id: String,
        /// Raw stored columns.
        row: Row,
        /// Persisted versioned three-way result.
        record: Box<ThreeWayReceiptRecord>,
    },
}

impl StoredReconciliationReceipt {
    /// True only for an attested, approved, drift-free three-way receipt.
    pub fn cutover_allowed(&self) -> bool {
        match self {
            Self::LegacyTwoOfThree { .. } => false,
            Self::ThreeWay { row, record, .. } => {
                record.cutover_allowed
                    && record.status == status_code(ThreeWayStatus::Verified)
                    && record.methodologist_approved
                    && record.delta_receivables == "0"
                    && record.delta_unapplied_cash == "0"
                    && record.delta_exposures.as_deref() == Some("0")
                    && record.exposure_diffs.is_empty()
                    && row.get("authenticated").map(String::as_str) == Some("1")
            }
        }
    }

    /// Status label suitable for UI and audit logs.
    pub fn label(&self) -> &str {
        match self {
            Self::LegacyTwoOfThree {
                completeness_label, ..
            } => completeness_label,
            Self::ThreeWay { record, .. } => &record.completeness_label,
        }
    }
}

pub(super) fn legacy_three_way_json() -> serde_json::Value {
    json!({
        "schemaVersion": "legacy.2of3",
        "status": status_code(ThreeWayStatus::IncompleteTwoOfThree),
        "completenessLabel": LEGACY_TWO_OF_THREE_LABEL,
        "cutoverAllowed": false,
        "deltaExposures": null,
        "itemizedChecked": false,
        "exposureDiffs": []
    })
}

struct ExposureLineClass {
    side: BalanceSide,
    adj: i64,
    debit_account: &'static str,
    credit_account: &'static str,
    kind: ExposureKind,
}

fn classify_exposure_line(
    code: &str,
    side: &str,
    amount: i64,
) -> Result<Option<ExposureLineClass>> {
    let neg = || {
        amount
            .checked_neg()
            .ok_or_else(|| invalid("exposure adjustment overflow"))
    };
    Ok(match (code, side) {
        ("76.09", "credit") => Some(ExposureLineClass {
            side: BalanceSide::UnappliedCash,
            adj: amount,
            debit_account: "62.02",
            credit_account: "76.09",
            kind: ExposureKind::OverCapture,
        }),
        ("76.02", "debit") => Some(ExposureLineClass {
            side: BalanceSide::UnappliedCash,
            adj: neg()?,
            debit_account: "76.02",
            credit_account: "62.02",
            kind: ExposureKind::OverRefund,
        }),
        ("76.19", "debit") => Some(ExposureLineClass {
            side: BalanceSide::Receivables,
            adj: amount,
            debit_account: "76.19",
            credit_account: "62.01",
            kind: ExposureKind::DiscrepancyShortage,
        }),
        ("76.19", "credit") => Some(ExposureLineClass {
            side: BalanceSide::UnappliedCash,
            adj: amount,
            debit_account: "62.02",
            credit_account: "76.19",
            kind: ExposureKind::DiscrepancyExcess,
        }),
        ("76.09" | "76.02", _) => return Err(invalid("unexpected account-76 exposure polarity")),
        _ => None,
    })
}

struct CollectedBalances {
    effects: Vec<(i64, BalanceEffect)>,
    gl_ar: i128,
    net_fx: i128,
    gl_cash: i128,
    quarantine_ar: i128,
    quarantine_cash: i128,
    explained_ar: i128,
    explained_cash: i128,
    open_exposures_total: i128,
    adjustments: Vec<ExplainedAdjustment>,
    open_exposures: Vec<OpenExposureBasis>,
}

fn add_i128(acc: &mut i128, delta: i128) -> Result<()> {
    *acc = acc
        .checked_add(delta)
        .ok_or_else(|| invalid("balance accumulation overflow"))?;
    Ok(())
}

fn narrow_i64(value: i128) -> Result<i64> {
    i64::try_from(value).map_err(|_| invalid("balance exceeds i64"))
}

impl Service {
    /// Commit the pinned exchange on the real command bus. Each retry rechecks live progress.
    pub async fn record_checkpoint(
        self: &Arc<Self>,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        proof: SignedCheckpoint,
    ) -> Result<CommandReceipt> {
        let route = self.checkpoint_route.as_ref().ok_or_else(service::denied)?;
        proof
            .verify(&self.source, route)
            .map_err(service::admission_error)?;
        let mut ctx = ctx.clone();
        ctx.correlation_id = aifina_core::CommandReceiptId::generate();
        self.send(
            bus,
            &ctx,
            service::RECONCILE,
            json!({"checkpoint":proof,"attempt":ctx.correlation_id}),
        )
        .await
    }
}

fn movement(kind: FactType, amount: i64) -> Result<(i64, i64)> {
    use FactType::*;
    let neg = || {
        amount
            .checked_neg()
            .ok_or_else(|| invalid("quarantine amount overflow"))
    };
    Ok(match kind {
        PaymentCaptured => (0, amount),
        RefundSucceeded => (0, neg()?),
        InvoiceIssued => (amount, 0),
        CreditNoteIssued | WriteOffRecorded => (neg()?, 0),
        AllocationApplied => (neg()?, neg()?),
        AllocationReversed => (amount, amount),
        ExposureOverCapture | ExposureOverRefund | ExposureDiscrepancy => (0, 0),
    })
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    async fn opening_movement(
        &mut self,
        source: &Service,
        stream: &str,
        opening: &Row,
        currency: CurrencyCode,
    ) -> Result<(i64, i64)> {
        let proof: SignedDelivery =
            serde_json::from_str(&opening["signature_evidence_jcs"]).map_err(invalid)?;
        let member = proof
            .admit_indexed(&source.source)
            .map_err(service::admission_error)?;
        let DeliveryRecord::Known(fact) = member.record() else {
            return Err(invalid("unverified opening economics"));
        };
        let details = fact.details();
        if details.money.currency != currency {
            return Ok((0, 0));
        }
        let (ar, cash) = movement(details.fact_type, details.money.minor)?;
        let old=self.rows("SELECT payload_jcs, stream_id FROM finbridge_inbox_fact WHERE tenant_id=$1 AND org_id=$2 AND source_fact_ref=$3",[details.source_fact_ref.as_str().into()]).await?;
        if let Some(old) = old.first() {
            if old["stream_id"] != stream {
                return Err(invalid("ambiguous posting owner"));
            }
            let original: aifina_bridges::finbridge::FactDetails =
                serde_json::from_str(&old["payload_jcs"]).map_err(invalid)?;
            if original.money.currency != currency {
                return Err(invalid("conflicting opening currency"));
            }
            let (a, c) = movement(original.fact_type, original.money.minor)?;
            return Ok((
                ar.checked_sub(a)
                    .ok_or_else(|| invalid("AR difference overflow"))?,
                cash.checked_sub(c)
                    .ok_or_else(|| invalid("cash difference overflow"))?,
            ));
        }
        Ok((ar, cash))
    }

    async fn collect_balances(
        &mut self,
        source: Option<&Service>,
        stream: &str,
        cursor: i64,
        version: i64,
        currency: CurrencyCode,
    ) -> Result<CollectedBalances> {
        let mut out = CollectedBalances {
            effects: Vec::new(),
            gl_ar: 0,
            net_fx: 0,
            gl_cash: 0,
            quarantine_ar: 0,
            quarantine_cash: 0,
            explained_ar: 0,
            explained_cash: 0,
            open_exposures_total: 0,
            adjustments: Vec::new(),
            open_exposures: Vec::new(),
        };
        let args: [Param; 2] = [stream.into(), cursor.into()];
        let ordinary = self
            .rows(
                include_str!("../../../sql/finbridge/checkpoint_lines.sql"),
                [args[0].clone(), args[1].clone(), version.into()],
            )
            .await?;
        let fx = self
            .rows(
                include_str!("../../../sql/finbridge/checkpoint_fx.sql"),
                args,
            )
            .await?;
        for (row, is_fx) in ordinary
            .into_iter()
            .map(|r| (r, false))
            .chain(fx.into_iter().map(|r| (r, true)))
        {
            if !row.contains_key("sealed")
                || (!is_fx && !row.contains_key("proven"))
                || !row.contains_key("code")
            {
                return Err(invalid("incomplete sealed journal lineage"));
            }
            if row["currency"] != currency.as_str() {
                continue;
            }
            let amount: i64 = row["amount"].parse().map_err(invalid)?;
            let debit = if row["side"] == "debit" {
                amount
            } else {
                -amount
            };
            let line_cursor = row["cursor"].parse().map_err(invalid)?;
            match row["code"].as_str() {
                "62.01" => {
                    out.effects.push((line_cursor, BalanceEffect::Ar(debit)));
                    add_i128(&mut out.gl_ar, i128::from(debit))?;
                    if is_fx {
                        out.effects.push((line_cursor, BalanceEffect::NetFx(debit)));
                        add_i128(&mut out.net_fx, i128::from(debit))?;
                    }
                }
                "62.02" => {
                    out.effects.push((line_cursor, BalanceEffect::Cash(-debit)));
                    add_i128(&mut out.gl_cash, i128::from(-debit))?;
                }
                code if !is_fx => {
                    if let Some(c) = classify_exposure_line(code, &row["side"], amount)? {
                        let fact_ref = row
                            .get("source_fact_ref")
                            .ok_or_else(|| invalid("missing source fact ref on exposure line"))?
                            .clone();
                        match c.side {
                            BalanceSide::Receivables => {
                                add_i128(&mut out.explained_ar, i128::from(c.adj))?
                            }
                            BalanceSide::UnappliedCash => {
                                add_i128(&mut out.explained_cash, i128::from(c.adj))?
                            }
                        }
                        add_i128(&mut out.open_exposures_total, i128::from(amount))?;
                        out.adjustments.push(ExplainedAdjustment {
                            source_fact_ref: fact_ref.clone(),
                            cursor: line_cursor,
                            debit_account: c.debit_account,
                            credit_account: c.credit_account,
                            side: c.side,
                            amount: c.adj,
                            exposure_kind: c.kind,
                        });
                        out.open_exposures.push(OpenExposureBasis {
                            source_fact_ref: fact_ref,
                            cursor: line_cursor,
                            kind: c.kind,
                            account: match c.kind {
                                ExposureKind::OverCapture => "76.09",
                                ExposureKind::OverRefund => "76.02",
                                ExposureKind::DiscrepancyShortage
                                | ExposureKind::DiscrepancyExcess => "76.19",
                            },
                            amount,
                        });
                    }
                }
                _ => (),
            }
        }
        if let Some(source) = source {
            let mut identities = std::collections::BTreeSet::new();
            for row in self.open_at(stream, cursor, version).await? {
                if !identities.insert(row.get("source_fact_ref").cloned()) {
                    return Err(invalid("ambiguous quarantine economics"));
                }
                let (ar, cash) = self
                    .opening_movement(source, stream, &row, currency)
                    .await?;
                add_i128(&mut out.quarantine_ar, i128::from(ar))?;
                add_i128(&mut out.quarantine_cash, i128::from(cash))?;
                out.effects
                    .push((cursor, BalanceEffect::OpenQuarantine { ar, cash }));
            }
        }
        Ok(out)
    }
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn reconcile_checkpoint(
        &mut self,
        source: &Service,
        raw: &str,
        now: i64,
    ) -> Result<String> {
        #[derive(serde::Deserialize)]
        struct Request {
            checkpoint: SignedCheckpoint,
        }
        let proof = serde_json::from_str::<Request>(raw)
            .map_err(invalid)?
            .checkpoint;
        let (checkpoint, exposure) = proof
            .verify(
                &source.source,
                source
                    .checkpoint_route
                    .as_ref()
                    .ok_or_else(service::denied)?,
            )
            .map_err(service::admission_error)?;
        let stream = self.lock_stream(source).await?;
        self.verify_active_owner(Some(&stream), source).await?;
        let p = self
            .progress(&stream)
            .await?
            .ok_or_else(|| invalid("missing progress"))?;
        if (p.processed, p.version) != (proof.cursor, proof.version) {
            return Err(invalid("checkpoint snapshot changed").with_status(409));
        }
        self.check_history(source, &stream, &p).await?;
        let evidence = canonicalize_jcs_string(
            &json!({"tenantId":self.scope.tenant_id,"orgId":self.scope.org_id,
            "subscription":source.source.request_envelope(),"exchange":proof}),
        )
        .map_err(invalid)?;
        if let Some(row) = self
            .reconciliation(&stream, proof.currency, p.processed, p.version)
            .await?
        {
            if row["authenticated"] != "1" || row["signed_checkpoint_jcs"] != evidence {
                return Err(invalid("conflicting immutable checkpoint").with_status(409));
            }
            return service::outcome(
                &stream,
                if row["delta_6201"] == "0" && row["delta_6202"] == "0" {
                    "VERIFIED"
                } else {
                    "DRIFT_DETECTED"
                },
            );
        }
        let collected = self
            .collect_balances(
                Some(source),
                &stream,
                p.processed,
                p.version,
                proof.currency,
            )
            .await?;
        let scope = self.scope.clone();
        let result = reconcile(
            checkpoint,
            collected
                .effects
                .into_iter()
                .map(|(cursor, effect)| BalanceRow {
                    scope: &scope,
                    origin: "finbridge",
                    cursor,
                    currency: proof.currency,
                    effect,
                }),
        )
        .map_err(invalid)?;
        let id = self
            .insert_reconciliation(&stream, p.version, &result, exposure, &evidence, now)
            .await?;
        if self.setting(&id, "checkpoint", "true".into(), now).await? != 1 {
            return Err(invalid("unable to attest the reconciled snapshot"));
        }
        service::outcome(
            &stream,
            if result.drift_detected() {
                "DRIFT_DETECTED"
            } else {
                "VERIFIED"
            },
        )
    }
}

impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Persist a versioned three-way reconciliation built from local sealed journal lines.
    ///
    /// Legacy two-sum receipts remain immutable; attempting to overwrite one returns 409.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit immutable checkpoint parameters avoid hidden defaults"
    )]
    pub async fn record_three_way_reconciliation(
        &mut self,
        stream: &str,
        version: i64,
        checkpoint: aifina_bridges::finbridge::BalanceCheckpoint,
        rule: ReconciliationRuleVersion,
        donor_open_exposures: Option<WireMoney>,
        donor_items: Option<&[DonorExposureBasis]>,
        signed_checkpoint: &str,
        checked_ms: i64,
    ) -> Result<StoredReconciliationReceipt> {
        if checkpoint.scope != self.scope {
            return Err(invalid("checkpoint scope mismatch"));
        }
        if rule.version.trim().is_empty() {
            return Err(invalid("reconciliation rule version required"));
        }
        let currency = checkpoint.open_ar.currency;
        let cursor = checkpoint.cursor;
        let donor_total = donor_open_exposures
            .map(|m| m.minor_in(currency).map(|v| v.to_string()))
            .transpose()
            .map_err(invalid)?;
        let donor_stored = donor_items
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        Ok(StoredDonorExposure {
                            source_fact_ref: item.source_fact_ref.clone(),
                            kind: kind_code(item.kind).into(),
                            amount: item.amount.minor_in(currency)?.to_string(),
                        })
                    })
                    .collect::<std::result::Result<Vec<_>, aifina_core::MoneyError>>()
            })
            .transpose()
            .map_err(invalid)?;
        let donor_cash = checkpoint
            .unapplied_cash
            .minor_in(currency)
            .map_err(invalid)?;
        if let Some(existing) = self
            .reconciliation_three_way(stream, currency, cursor, version)
            .await?
        {
            return match existing {
                StoredReconciliationReceipt::LegacyTwoOfThree { .. } => Err(invalid(
                    "cannot overwrite immutable legacy two-check receipt",
                )
                .with_status(409)),
                StoredReconciliationReceipt::ThreeWay {
                    ref row,
                    ref record,
                    ..
                } => {
                    if row["signed_checkpoint_jcs"] != signed_checkpoint
                        || row["open_ar"] != checkpoint.open_ar.minor.to_string()
                        || row["unapplied_cash"] != donor_cash.to_string()
                        || record.rule_version != rule.version
                        || record.methodologist_approved != rule.methodologist_approved
                        || record.donor_open_exposures_total != donor_total
                        || record.donor_exposures != donor_stored
                    {
                        return Err(
                            invalid("conflicting immutable three-way checkpoint").with_status(409)
                        );
                    }
                    Ok(existing)
                }
            };
        }
        if !self.open_at(stream, cursor, version).await?.is_empty() {
            return Err(invalid(
                "open quarantine requires verified service source for three-way reconciliation",
            ));
        }
        let collected = self
            .collect_balances(None, stream, cursor, version, currency)
            .await?;
        let gl_ar_ex_fx = collected
            .gl_ar
            .checked_sub(collected.net_fx)
            .ok_or_else(|| invalid("FX balance subtraction overflow"))?;
        let comparable_ar = gl_ar_ex_fx
            .checked_add(collected.explained_ar)
            .and_then(|v| v.checked_add(collected.quarantine_ar))
            .ok_or_else(|| invalid("comparable receivables overflow"))?;
        let comparable_cash = collected
            .gl_cash
            .checked_add(collected.explained_cash)
            .and_then(|v| v.checked_add(collected.quarantine_cash))
            .ok_or_else(|| invalid("comparable cash overflow"))?;
        let local = AccountBasisSummary {
            scope: self.scope.clone(),
            cutoff_cursor: cursor,
            currency,
            rule: rule.clone(),
            gl_receivables: narrow_i64(collected.gl_ar)?,
            gl_unapplied_cash: narrow_i64(collected.gl_cash)?,
            explained_receivables: narrow_i64(collected.explained_ar)?,
            explained_unapplied_cash: narrow_i64(collected.explained_cash)?,
            comparable_receivables: narrow_i64(comparable_ar)?,
            comparable_unapplied_cash: narrow_i64(comparable_cash)?,
            cash_movement_count: 0,
            net_cash_movement: 0,
            open_exposures_total: narrow_i64(collected.open_exposures_total)?,
            adjustments: collected.adjustments,
            open_exposures: collected.open_exposures,
            skipped_duplicates: 0,
            excluded_foreign_currency: 0,
            excluded_outside_cutoff: 0,
        };
        let three_way = compare_three_way(
            &local,
            checkpoint.open_ar,
            checkpoint.unapplied_cash,
            donor_open_exposures,
            donor_items,
        )
        .map_err(invalid)?;
        let scope = self.scope.clone();
        let recon = reconcile(
            checkpoint,
            collected.effects.into_iter().map(|(c, effect)| BalanceRow {
                scope: &scope,
                origin: "finbridge",
                cursor: c,
                currency,
                effect,
            }),
        )
        .map_err(invalid)?;
        let stored_exposure = donor_open_exposures.unwrap_or_else(|| WireMoney::new(0, currency));
        let recon_id = self
            .insert_reconciliation(
                stream,
                version,
                &recon,
                stored_exposure,
                signed_checkpoint,
                checked_ms,
            )
            .await?;
        let record = ThreeWayReceiptRecord::from_result(
            version,
            &local,
            donor_open_exposures,
            donor_items,
            &three_way,
            checked_ms,
        )?;
        let record_jcs = canonicalize_jcs_string(&record).map_err(invalid)?;
        if self
            .setting(&recon_id, "three_way", record_jcs, checked_ms)
            .await?
            != 1
        {
            return Err(invalid("unable to persist three-way reconciliation"));
        }
        let stamp = if three_way.status.cutover_allowed() {
            "true"
        } else {
            "false"
        };
        if self
            .setting(&recon_id, "checkpoint", stamp.into(), checked_ms)
            .await?
            != 1
        {
            return Err(invalid("unable to attest three-way reconciliation"));
        }
        self.reconciliation_three_way(stream, currency, cursor, version)
            .await?
            .ok_or_else(|| invalid("missing persisted three-way receipt"))
    }

    /// Read a historical reconciliation receipt without altering it.
    ///
    /// Rows written without a versioned three-way record are classified as incomplete (2/3)
    /// and never authorize cutover.
    pub async fn reconciliation_three_way(
        &mut self,
        stream: &str,
        currency: CurrencyCode,
        cursor: i64,
        version: i64,
    ) -> Result<Option<StoredReconciliationReceipt>> {
        let Some(row) = self
            .reconciliation(stream, currency, cursor, version)
            .await?
        else {
            return Ok(None);
        };
        let recon_id = row
            .get("id")
            .ok_or_else(|| invalid("missing reconciliation id"))?
            .clone();
        if let Some(raw) = row.get("three_way_jcs") {
            let record: ThreeWayReceiptRecord = serde_json::from_str(raw).map_err(invalid)?;
            return Ok(Some(StoredReconciliationReceipt::ThreeWay {
                recon_id,
                row,
                record: Box::new(record),
            }));
        }
        let parse = |key: &str| row[key].parse::<i64>().map_err(invalid);
        let legacy = aifina_bridges::finbridge::Reconciliation {
            checkpoint: aifina_bridges::finbridge::BalanceCheckpoint {
                scope: self.scope.clone(),
                cursor,
                open_ar: WireMoney::new(parse("open_ar")?, currency),
                unapplied_cash: WireMoney::new(parse("unapplied_cash")?, currency),
            },
            gl_ar: parse("gl_ar")?,
            net_fx: parse("net_fx")?,
            gl_cash: parse("gl_cash")?,
            quarantine_ar: parse("quarantine_ar")?,
            quarantine_cash: parse("quarantine_cash")?,
            delta_6201: parse("delta_6201")?,
            delta_6202: parse("delta_6202")?,
        };
        let status = assess_legacy_receipt(&legacy);
        Ok(Some(StoredReconciliationReceipt::LegacyTwoOfThree {
            recon_id,
            row,
            status,
            completeness_label: completeness_label(status),
        }))
    }
}
