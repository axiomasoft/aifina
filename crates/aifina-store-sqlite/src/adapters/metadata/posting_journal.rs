//! Materialize additive lines using the workspace's historical account and journal rules.
use super::{field, invalid};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, QtyMicro,
    TenantCtx,
};
use aifina_ledger::domain::{
    coa::{LegInput, LegSide},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use aifina_studio::hooks::lifecycle_runner::{HookFailure, PostingLine};
use aifina_tax::ports::TaxStorePort;
use std::collections::{BTreeMap, VecDeque};

#[expect(
    clippy::too_many_arguments,
    reason = "Combines document facts and validated guest additions on the borrowed transaction"
)]
pub(super) async fn augment(
    db: &mut impl TaxStorePort,
    postgres: bool,
    ctx: &TenantCtx,
    id: &DocumentId,
    date: BusinessDate,
    currency: CurrencyCode,
    base: Option<PostingGroup>,
    lines: Vec<PostingLine>,
) -> Result<Option<PostingGroup>, ProblemDetails> {
    if lines.is_empty() {
        return Ok(base);
    }
    let bridge = ReconBridgeCode::Identical;
    let mut group = base.unwrap_or_else(|| PostingGroup {
        document_id: Some(id.clone()),
        economic_date: date,
        doc_signed_on: date,
        occurred_on: date,
        edo_received_on: None,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: currency,
        recon_bridge_code: bridge,
        entries: bridge
            .books()
            .iter()
            .map(|&book_code| JournalEntry {
                book_code,
                occurred_on: None,
                lines: Vec::new(),
                pairs: Vec::new(),
            })
            .collect(),
    });
    // Resolve only the requested accounts in one query, under this organization's effective date.
    let ids: Vec<_> = lines.iter().map(|l| &l.account_id).collect();
    let members = if postgres {
        "SELECT jsonb_array_elements_text(CAST($3 AS jsonb))"
    } else {
        "SELECT value FROM json_each($3)"
    };
    let sql = format!(
        "SELECT v.id,v.account_id FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id WHERE v.org_id=$1 AND v.valid_from<=$2 AND (v.valid_to IS NULL OR v.valid_to>$2) AND v.superseded_by_id IS NULL AND a.closed_on IS NULL AND v.account_id IN ({members})"
    );
    let mut versions = BTreeMap::new();
    for r in db
        .rows(
            &sql,
            vec![
                ctx.org_id.as_str().into(),
                date.to_string().as_str().into(),
                aifina_core::canonicalize_jcs_string(&ids)
                    .map_err(invalid)?
                    .as_str()
                    .into(),
            ],
        )
        .await?
    {
        versions.insert(
            field(&r, "account_id")?.to_owned(),
            PrefixedUlid::parse(field(&r, "id")?).map_err(invalid)?,
        );
    }
    for entry in &mut group.entries {
        let mut dr = VecDeque::new();
        let mut cr = VecDeque::new();
        let zero = Money::zero(currency);
        for line in &lines {
            let (side, amount, queue) = match (line.debit.minor, line.credit.minor) {
                (d, 0) if d > 0 => (LegSide::Debit, line.debit, &mut dr),
                (0, c) if c > 0 => (LegSide::Credit, line.credit, &mut cr),
                _ => {
                    return Err(HookFailure::Domain(
                        "Each posting leg needs exactly one positive amount".into(),
                    )
                    .problem());
                }
            };
            if amount.currency != currency {
                return Err(invalid("Hook currency differs from document"));
            }
            let version = versions
                .get(line.account_id.as_str())
                .ok_or_else(|| invalid("Unknown hook account"))?;
            entry.lines.push(JournalLine {
                leg: LegInput {
                    account_version_id: version.clone(),
                    side,
                    amount,
                    base_amount: amount,
                    hot_slots: Default::default(),
                    extra_dims: Default::default(),
                },
                nu_amount: zero,
                qty_micro: QtyMicro(0),
                dimension_set_id: None,
                pbu18_origin: None,
                tax_diff_code: None,
                tax_calculation_id: None,
            });
            queue.push_back((
                u16::try_from(entry.lines.len()).map_err(invalid)?,
                amount.minor,
            ));
        }
        // Pair in guest order. Every iteration exhausts at least one endpoint.
        while let (Some((d, debit)), Some((c, credit))) = (dr.front_mut(), cr.front_mut()) {
            let minor = (*debit).min(*credit);
            entry.pairs.push(JournalPair {
                debit_line_no: *d,
                credit_line_no: *c,
                base_amount: Money::new(minor, currency).map_err(invalid)?,
                nu_amount: zero,
            });
            *debit -= minor;
            *credit -= minor;
            if *debit == 0 {
                dr.pop_front();
            }
            if *credit == 0 {
                cr.pop_front();
            }
        }
    }
    Ok(Some(group))
}
