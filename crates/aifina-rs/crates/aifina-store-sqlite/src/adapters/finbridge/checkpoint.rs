use super::{
    service::{self, Service},
    *,
};
use aifina_bridges::finbridge::{
    BalanceEffect, BalanceRow, DeliveryRecord, FactType, SignedCheckpoint, SignedDelivery,
    reconcile,
};
use aifina_core::{CurrencyCode, canonicalize_jcs_string};
use aifina_ports::{CommandBus, CommandReceipt};
use serde_json::json;
use std::sync::Arc;

/// Serialize changes to the organization's FinBridge close evidence before reading it.
pub async fn lock_close(db: &mut impl TaxStorePort, org: &str) -> Result<()> {
    db.lock(org, "finbridge.period.close").await
}

/// Invalidate exact-cursor evidence when valuation changes an attributable open item.
pub async fn advance_fx_version(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &str,
) -> Result<()> {
    lock_close(db, ctx.org_id.as_str()).await?;
    db.execute(
        include_str!("../../../sql/finbridge/advance_fx_version.sql"),
        vec![
            ctx.tenant_id.as_str().into(),
            ctx.org_id.as_str().into(),
            id.into(),
        ],
    )
    .await?;
    Ok(())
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

impl<D: JournalTx> FinBridgeStore<D> {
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
        let mut effects = Vec::new();
        let args: [Param; 2] = [stream.as_str().into(), p.processed.into()];
        let ordinary = self
            .rows(
                include_str!("../../../sql/finbridge/checkpoint_lines.sql"),
                [args[0].clone(), args[1].clone(), p.version.into()],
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
            if row["currency"] != proof.currency.as_str() {
                continue;
            }
            let amount: i64 = row["amount"].parse().map_err(invalid)?;
            let debit = if row["side"] == "debit" {
                amount
            } else {
                -amount
            };
            let cursor = row["cursor"].parse().map_err(invalid)?;
            match row["code"].as_str() {
                "62.01" => {
                    effects.push((cursor, BalanceEffect::Ar(debit)));
                    if is_fx {
                        effects.push((cursor, BalanceEffect::NetFx(debit)));
                    }
                }
                "62.02" => effects.push((cursor, BalanceEffect::Cash(-debit))),
                _ => (),
            }
        }
        let mut identities = std::collections::BTreeSet::new();
        for row in self.open_at(&stream, p.processed, p.version).await? {
            if !identities.insert(row.get("source_fact_ref").cloned()) {
                return Err(invalid("ambiguous quarantine economics"));
            }
            let (ar, cash) = self
                .opening_movement(source, &stream, &row, proof.currency)
                .await?;
            effects.push((p.processed, BalanceEffect::OpenQuarantine { ar, cash }));
        }
        let scope = self.scope.clone();
        let result = reconcile(
            checkpoint,
            effects.into_iter().map(|(cursor, effect)| BalanceRow {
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
