//! Match fiscal references against the organization's imported settlement registries.
use super::posting::reconcile;
use crate::engines::bad_pack;
use aifina_bridges::shift_close::Shift;
use aifina_core::{Money, ProblemDetails, TenantCtx};
use aifina_ports::{AcquiringSlip, AcquiringSlipRegistry};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::{
    acquiring::reconciliation_engine::{MatchReferences, RegistryEvidence},
    dedup::StatementScope,
};
use std::collections::BTreeMap;

/// Return confirmed provider-to-fiscal links for the immutable shift receipt.
pub async fn links(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    shift: &Shift,
    account: &str,
) -> Result<Vec<(String, String)>, ProblemDetails> {
    let scope = StatementScope {
        org: ctx.org_id.clone(),
        account: account.parse().map_err(bad_pack)?,
    };
    let (first, last) = (
        shift
            .parts
            .first_key_value()
            .ok_or_else(|| bad_pack("empty shift"))?
            .0,
        shift
            .parts
            .last_key_value()
            .ok_or_else(|| bad_pack("empty shift"))?
            .0,
    );
    let rows = db
        .rows(
            include_str!("bank.sql"),
            vec![
                ctx.org_id.as_str().into(),
                ctx.tenant_id.as_str().into(),
                account.into(),
                first.to_string().into(),
                last.checked_add_days(4)
                    .map_err(bad_pack)?
                    .to_string()
                    .into(),
                shift.currency.as_str().into(),
            ],
        )
        .await?;
    let mut batches = BTreeMap::new();
    for r in rows {
        let amount =
            |k: &str| Money::new(r[k].parse().map_err(bad_pack)?, shift.currency).map_err(bad_pack);
        let id = r["provider_slip_id"].clone();
        let date = r["settlement_date"].parse().map_err(bad_pack)?;
        let (registry, refs) = batches
            .entry((date, r["batch_id"].clone()))
            .or_insert_with(|| {
                (
                    AcquiringSlipRegistry {
                        settlement_date: date,
                        slips: Vec::new(),
                    },
                    BTreeMap::new(),
                )
            });
        registry.slips.push(AcquiringSlip {
            slip_id: id.clone(),
            gross_amount: amount("gross")?,
            fee_amount: amount("fee")?,
            vat_rate_nano: 0,
            is_sbp: r["rail"] == "SBP",
        });
        refs.insert(
            id,
            MatchReferences {
                network_id: r.get("network_id").cloned(),
                rrn: r.get("rrn").cloned(),
                authorization: r.get("authorization_code").cloned(),
                terminal: r.get("terminal_id").cloned(),
                shift: r.get("shift_ref").cloned(),
            },
        );
    }
    let mut links = BTreeMap::new();
    for (registry, references) in batches.values() {
        for link in reconcile(
            shift,
            &scope,
            &RegistryEvidence {
                scope: &scope,
                registry,
                references,
            },
        )?
        .into_iter()
        .flatten()
        {
            if links
                .insert(link.receipt_id.to_string(), link.slip_id)
                .is_some()
            {
                return Err(bad_pack("ambiguous fiscal link across registries"));
            }
        }
    }
    Ok(links.into_iter().collect())
}
