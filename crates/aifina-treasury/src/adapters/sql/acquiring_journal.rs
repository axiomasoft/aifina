//! Emit one balanced group using the active chart at the settlement date.
use crate::acquiring::posting_service::Posting;
use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PaymentId, ProblemDetails, QtyMicro,
    TenantCtx, domain::temporal::TemporalSlice,
};
use aifina_ledger::{
    domain::{
        coa::{BookScope, LegInput, LegSide},
        dimensions::HotDimensionSlots,
        journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
    },
    ports::coa::CoaRepository,
};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use std::collections::BTreeMap;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

/// Effective journal mapping from organization settings for one receiving account.
#[derive(Default, Deserialize)]
#[serde(transparent)]
pub struct JournalMapping {
    accounts: BTreeMap<String, BTreeMap<String, AccountMapping>>,
    #[serde(skip)]
    tax_only: Vec<Posting>,
    #[serde(skip)]
    currency: Option<CurrencyCode>,
    #[serde(skip)]
    valued: Vec<(String, String, Money, Money)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountMapping {
    code: String,
    #[serde(default)]
    hot_slots: HotDimensionSlots,
}

impl JournalMapping {
    /// Separate income-tax valuations are posted only to the statutory journal.
    pub fn with_tax_postings(currency: CurrencyCode, tax_only: Vec<Posting>) -> Self {
        Self {
            tax_only,
            currency: Some(currency),
            ..Self::default()
        }
    }

    /// Map an event with independently recognized financial and statutory tax amounts.
    pub fn from_valuations(
        entries: Vec<(String, String, Money, Money)>,
        currency: CurrencyCode,
    ) -> Self {
        Self {
            valued: entries,
            currency: Some(currency),
            ..Self::default()
        }
    }

    /// Bind one statutory account to its management counterpart for this posting only.
    pub fn map_management(&mut self, statutory: &str, management: &str) {
        let book = self
            .accounts
            .entry(BookScope::Mgmt.as_str().into())
            .or_default();
        let account = AccountMapping {
            code: management.into(),
            hot_slots: Default::default(),
        };
        book.insert(statutory.into(), account);
    }

    /// Load effective journal mappings for a receiving bank account from organization settings.
    pub async fn load(
        db: &mut impl DualDbSqlTx,
        ctx: &TenantCtx,
        account: &PaymentId,
    ) -> Result<Self, ProblemDetails> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Settings {
            #[serde(default)]
            acquiring_ledger: BTreeMap<String, JournalMapping>,
        }
        let row = db
            .query_rows(
                "SELECT CAST(o.settings AS TEXT) AS settings FROM core_organization o JOIN bnk_account a ON a.org_id=o.id
                 WHERE o.id=$1 AND a.id=$2 AND o.functional_currency=a.currency_code",
                vec![ctx.org_id.as_str().into(), account.as_str().into()],
            )
            .await?
            .pop()
            .ok_or_else(|| invalid("incompatible receiving account"))?;
        let mut settings: Settings =
            serde_json::from_str(row.text("settings")?).map_err(invalid)?;
        Ok(settings
            .acquiring_ledger
            .remove(account.as_str())
            .unwrap_or_default())
    }
}

/// Transaction-bound port implemented by the two bank writers.
pub trait AcquiringJournal {
    /// Seal the posting on this writer and return its statutory header identity.
    fn post(
        &mut self,
        ctx: &TenantCtx,
        date: BusinessDate,
        mapping: &JournalMapping,
        legs: &[Posting],
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<JournalEntryId, ProblemDetails>> + Send;
}

/// Resolve effective account versions for both required book emissions.
pub async fn group(
    coa: &mut impl CoaRepository,
    ctx: &TenantCtx,
    date: BusinessDate,
    legs: &[Posting],
    mapping: &JournalMapping,
    now: i64,
) -> Result<PostingGroup, ProblemDetails> {
    let bridge = ReconBridgeCode::Identical;
    let currency = mapping.currency.unwrap_or(CurrencyCode::RUB);
    let zero = Money::zero(currency);
    let slice = TemporalSlice {
        valid_on: date,
        known_at_ms: now,
    };
    let mut entries = Vec::new();
    for &book in bridge.books() {
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        let financial = legs.iter().map(|p| (p.debit, p.credit, p.amount, zero));
        let tax = mapping
            .tax_only
            .iter()
            .filter(|_| book == BookScope::Rsbu)
            .map(|p| (p.debit, p.credit, zero, p.amount));
        let valued = mapping.valued.iter().filter_map(|(dr, cr, base, nu)| {
            let nu = if book == BookScope::Rsbu { *nu } else { zero };
            (base.minor != 0 || nu.minor != 0).then_some((dr.as_str(), cr.as_str(), *base, nu))
        });
        for (dr, cr, base, nu) in financial.chain(tax).chain(valued) {
            let debit_line_no = u16::try_from(lines.len() + 1).map_err(invalid)?;
            for (code, side) in [(dr, LegSide::Debit), (cr, LegSide::Credit)] {
                let mapped = mapping
                    .accounts
                    .get(book.as_str())
                    .and_then(|accounts| accounts.get(code));
                let resolved = mapped.map_or(code, |m| m.code.as_str());
                if book == BookScope::Rsbu && resolved != code {
                    return Err(invalid("unexpected statutory settlement account"));
                }
                let version = match coa
                    .resolve_account_by_code(ctx, book, resolved, slice)
                    .await?
                {
                    Some(version) => version,
                    None => coa
                        .resolve_account_by_code(ctx, BookScope::Shared, resolved, slice)
                        .await?
                        .ok_or_else(|| invalid("missing settlement account"))?,
                };
                lines.push(JournalLine {
                    leg: LegInput {
                        account_version_id: version.id,
                        side,
                        amount: base,
                        base_amount: base,
                        hot_slots: mapped.map(|m| m.hot_slots.clone()).unwrap_or_default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: nu,
                    qty_micro: QtyMicro(0),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                });
            }
            pairs.push(JournalPair {
                debit_line_no,
                credit_line_no: debit_line_no + 1,
                base_amount: base,
                nu_amount: nu,
            });
        }
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs,
        });
    }
    Ok(PostingGroup {
        document_id: None,
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: (!mapping.tax_only.is_empty()
            || mapping.valued.iter().any(|e| e.3.minor != 0))
        .then(|| date.to_string()[..7].to_owned()),
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: currency,
        recon_bridge_code: bridge,
        entries,
    })
}
