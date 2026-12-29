//! Two-book attendance accrual and payout recognition in the caller's payroll transaction.
#[cfg(test)]
mod smoke;

use aifina_bridges::sibling::{
    attendance::{AttendanceBatch, Payload, Summary, posting_date},
    deal::invalid,
};
use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, ProblemDetails, QtyMicro,
    domain::temporal::TemporalSlice,
};
use aifina_sdk::aifina_sdk_accounting::{
    application::{
        posting_pipeline::PostingPipeline,
        red_storno_service::{RedStornoService, ReverseCommand},
    },
    domain::{
        coa::{BookScope, LegInput, LegSide},
        dimensions::{DimensionRegistry, HotDimensionSlots},
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            storno::StornoMode,
        },
    },
    ports::settlement::SettlementRepository,
};
use aifina_tax::ports::{DualDbSqlTx, TaxStorePort};

/// A role and its analytics from the effective org policy.
pub struct PayrollAccount {
    /// Local book's account code.
    pub code: String,
    /// Resolved HR direction when allowed for this role.
    pub direction_id: Option<PrefixedUlid>,
    /// Configured payroll article.
    pub article_id: Option<PrefixedUlid>,
}

/// Read policy and persist all effects on the same admitted organization transaction.
pub trait AttendanceTransaction: SettlementRepository {
    /// Row adapter borrowing this repository's connection.
    fn data(&mut self) -> impl TaxStorePort;
    /// Look up the dated org binding for a statutory role and optional source direction.
    fn payroll_account(
        &mut self,
        book: BookScope,
        direction: Option<&str>,
        role: &str,
        slice: TemporalSlice,
    ) -> impl Future<Output = Result<PayrollAccount, ProblemDetails>>;
    /// Resolve deadline version and calendar-adjusted due date from the active RU pack.
    fn payout_deadline(
        &mut self,
        payout: BusinessDate,
        window: &str,
    ) -> impl Future<Output = Result<(PrefixedUlid, BusinessDate), ProblemDetails>>;
}

/// Inbox references to the accepted group and its optional draft.
pub struct PayrollResult {
    /// One sealed journal entry identifying the whole group.
    pub posting_entry_id: JournalEntryId,
    /// The draft obligation created with the group.
    pub obligation_id: Option<PrefixedUlid>,
}

struct Draft {
    payout: BusinessDate,
    window: String,
    amount: i64,
}

fn payout_window(date: BusinessDate) -> String {
    let month = date.inner().month() - 1;
    let quarter = [21, 31, 33, 34][usize::from(month.unsigned_abs()) / 3];
    let code = month % 3 + if date.inner().day() <= 22 { 1 } else { 11 };
    format!("{quarter}/{code:02}")
}

type Endpoint = (PrefixedUlid, HotDimensionSlots);
type ResultOf<T> = Result<T, ProblemDetails>;

async fn resolve(
    tx: &mut impl AttendanceTransaction,
    slice: TemporalSlice,
    book: BookScope,
    direction: Option<&str>,
    role: &str,
) -> ResultOf<Endpoint> {
    let account = tx.payroll_account(book, direction, role, slice).await?;
    if book == BookScope::Rsbu {
        let compatible = if role == "expense" {
            matches!(account.code.as_str(), "20.01" | "25.01" | "26" | "44.01")
        } else {
            account.code == role
        };
        if !compatible {
            return Err(invalid("incompatible statutory payroll role"));
        }
    }
    if role == "expense" && account.direction_id.is_none()
        || direction.is_none() && account.direction_id.is_some()
        || book == BookScope::Rsbu && role == "26" && account.article_id.is_none()
    {
        return Err(invalid("incompatible payroll analytics"));
    }
    let ctx = tx.tenant_ctx().clone();
    let version = tx
        .resolve_account_by_code(&ctx, book, &account.code, slice)
        .await?
        .ok_or_else(|| invalid("missing dated payroll account"))?;
    if !version.is_postable {
        return Err(invalid("payroll role requires a postable account"));
    }
    let slots = HotDimensionSlots {
        direction_id: account.direction_id,
        article_id: account.article_id,
        ..Default::default()
    };
    for (slot, id) in slots.populated_targets() {
        if !tx.verify_hot_slot_target_owned(&ctx, slot, &id).await? {
            return Err(invalid("unknown payroll dimension"));
        }
    }
    DimensionRegistry::validate_leg_dimensions(
        &version.code,
        &version.subkonto_schema,
        &slots,
        &Default::default(),
    )?;
    Ok((version.id, slots))
}

async fn project(
    summary: &Summary,
    economic: BusinessDate,
    occurred: BusinessDate,
    payout: Option<BusinessDate>,
    mut endpoint: impl AsyncFnMut(BookScope, Option<&str>, &'static str) -> ResultOf<Endpoint>,
) -> ResultOf<(PostingGroup, Option<Draft>)> {
    let zero = Money::zero(CurrencyCode::RUB);
    let mut entries = Vec::new();
    for &book in ReconBridgeCode::Identical.books() {
        let mut lines = Vec::new();
        let mut pairs = Vec::new();
        for (dir, amounts) in &summary.by_direction {
            let direction = dir.as_deref();
            let expense = if direction.is_none() { "26" } else { "expense" };
            let ndfl = if payout.is_some() { amounts.ndfl } else { 0 };
            for (dr, cr, minor) in [
                (expense, "70.01", amounts.gross),
                (expense, "69.09", amounts.unified),
                (expense, "69.11", amounts.trauma),
                ("70.01", "68.01", ndfl),
            ] {
                if minor == 0 {
                    continue;
                }
                let amount = Money::new(minor, CurrencyCode::RUB).map_err(invalid)?;
                let cr_no = u16::try_from(lines.len() + 2).map_err(invalid)?;
                for (side, role) in [(LegSide::Debit, dr), (LegSide::Credit, cr)] {
                    let (account_version_id, hot_slots) = endpoint(book, direction, role).await?;
                    lines.push(JournalLine {
                        leg: LegInput {
                            account_version_id,
                            side,
                            amount,
                            base_amount: amount,
                            hot_slots,
                            extra_dims: Default::default(),
                        },
                        nu_amount: zero,
                        qty_micro: QtyMicro(0),
                        dimension_set_id: None,
                        pbu18_origin: None,
                        tax_diff_code: None,
                        tax_calculation_id: None,
                    });
                }
                pairs.push(JournalPair {
                    debit_line_no: cr_no - 1,
                    credit_line_no: cr_no,
                    base_amount: amount,
                    nu_amount: zero,
                });
            }
        }
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs,
        });
    }
    let draft = payout
        .filter(|_| summary.total.ndfl != 0)
        .map(|payout| Draft {
            payout,
            window: payout_window(payout),
            amount: summary.total.ndfl,
        });
    Ok((
        PostingGroup {
            document_id: None,
            economic_date: economic,
            doc_signed_on: economic,
            edo_received_on: None,
            occurred_on: occurred,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
            functional_currency: CurrencyCode::RUB,
            recon_bridge_code: ReconBridgeCode::Identical,
            entries,
        },
        draft,
    ))
}

/// Apply a validated summary and replace its predecessor. The caller rolls back on any error.
pub async fn apply(
    tx: &mut impl AttendanceTransaction,
    batch: &AttendanceBatch,
    previous: Option<&PayrollResult>,
    now: i64,
) -> ResultOf<PayrollResult> {
    let Payload::Summary(summary) = &batch.payload else {
        return Err(invalid("expected payroll summary"));
    };
    let date = posting_date(tx, batch.period_end).await?;
    let slice = TemporalSlice {
        valid_on: date,
        known_at_ms: now,
    };
    let (group, draft) = project(
        summary,
        batch.period_end,
        date,
        batch.payout_date,
        async |book, dir, role| resolve(tx, slice, book, dir, role).await,
    )
    .await?;
    let org = tx.org_id();
    let obligation = if let Some(d) = draft {
        let (version, due) = tx.payout_deadline(d.payout, &d.window).await?;
        Some((
            d,
            version,
            due,
            PrefixedUlid::generate("tax").map_err(invalid)?,
        ))
    } else {
        None
    };
    if let Some(prior) = previous {
        RedStornoService::reverse(
            tx,
            ReverseCommand {
                entry_id: prior.posting_entry_id.clone(),
                occurred_on: date,
                reason: "Attendance revision".into(),
                mode: Some(StornoMode::RedNegative),
                partial: None,
                tax_period_nu: None,
                vat_period: None,
                vat_sheet_kind: None,
            },
            now,
        )
        .await?;
        if let Some(id) = &prior.obligation_id {
            let changed = tx.data().execute("UPDATE tax_obligation SET status='CANCELLED' WHERE org_id=$1 AND id=$2 AND status='DRAFT'",
                vec![org.as_str().into(),id.as_str().into()]).await?;
            if changed != 1 {
                return Err(invalid("previous payroll obligation must be a draft"));
            }
        }
    }
    let sealed = PostingPipeline::commit_posting_group(tx, group, now).await?;
    let obligation_id = if let Some((draft, version, due, id)) = obligation {
        let period = format!("{}-{}", draft.payout.inner().year(), draft.window);
        tx.data().execute("INSERT INTO tax_obligation (org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id) VALUES ($1,$2,$3,'68.90',$4,$5,$6,'DRAFT',$7)",
            vec![org.as_str().into(),id.as_str().into(),now.into(),period.into(),due.to_string().into(),draft.amount.into(),version.as_str().into()]).await?;
        Some(id)
    } else {
        None
    };
    Ok(PayrollResult {
        posting_entry_id: sealed.identities[0].id.clone(),
        obligation_id,
    })
}
