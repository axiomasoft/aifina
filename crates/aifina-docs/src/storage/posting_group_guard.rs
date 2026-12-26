//! Mandatory posting group policy, base group construction, and pre-seal verification.
//!
//! Enforces CP-140 for organizations configured with a mandatory posting book while
//! preserving explicit operational-only profiles without hardcoding country or account tokens.
#![forbid(unsafe_code)]

use crate::{invalid, model::PrimaryDocument, storage::require_sealed_group};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, QtyMicro, TenantCtx,
};
use aifina_ledger::domain::{
    coa::{BookScope, LegInput, LegSide},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use aifina_tax::ports::TaxStorePort;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Policy mode governing whether `docs.post_primary` requires a verified sealed journal group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PostingPolicyMode {
    /// Operational register only; does not require a sealed journal group.
    OperationalOnly,
    /// Mandatory accounting profile; aborts posting if required sealed group is missing or invalid.
    Mandatory,
}

/// Config-driven account mapping for standard primary receipt posting.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrimaryPostingRule {
    /// Debit account ID for accepted net stock/inventory valuation.
    pub stock_debit_account_id: String,
    /// Debit account ID for deductible tax when accepted VAT is non-zero.
    #[serde(default)]
    pub tax_debit_account_id: Option<String>,
    /// Credit account ID for gross payable settlement.
    pub payable_credit_account_id: String,
}

/// Organization-scoped posting policy stored under `core_organization.settings.primaryPostingPolicy`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrimaryPostingPolicy {
    /// Explicit mode separating mandatory accounting from operational-only installations.
    pub mode: PostingPolicyMode,
    /// Books that must contain a sealed, balanced, document-linked entry before sealing.
    #[serde(default)]
    pub mandatory_books: Vec<BookScope>,
    /// Optional standard posting rule applied as the base posting group.
    #[serde(default)]
    pub rules: Option<PrimaryPostingRule>,
    /// Optional explicit allow-list of postable account IDs for the mandatory group.
    #[serde(default)]
    pub allowed_account_ids: Vec<String>,
    /// When true, `docs.post_primary` requires a matching fresh `previewToken`.
    #[serde(default)]
    pub require_posting_preview: bool,
}

impl PrimaryPostingPolicy {
    /// Default backward-compatible policy when `primaryPostingPolicy` is absent.
    #[must_use]
    pub const fn operational_only() -> Self {
        Self {
            mode: PostingPolicyMode::OperationalOnly,
            mandatory_books: Vec::new(),
            rules: None,
            allowed_account_ids: Vec::new(),
            require_posting_preview: false,
        }
    }

    /// Returns `true` when sealing requires a verified sealed journal group.
    #[must_use]
    pub const fn is_mandatory(&self) -> bool {
        matches!(self.mode, PostingPolicyMode::Mandatory)
    }

    /// Validates internal policy invariants so misconfiguration never silently bypasses protection.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let policy_err = |msg: &str| {
            ProblemDetails::from_code("aifina.ledger.invalid_posting_policy", msg).with_status(422)
        };
        match self.mode {
            PostingPolicyMode::OperationalOnly => {
                if !self.mandatory_books.is_empty() {
                    return Err(policy_err(
                        "operational_only profile cannot declare mandatoryBooks",
                    ));
                }
            }
            PostingPolicyMode::Mandatory => {
                if self.mandatory_books.is_empty() {
                    return Err(policy_err(
                        "mandatory posting policy requires at least one mandatory book",
                    ));
                }
                if self
                    .mandatory_books
                    .iter()
                    .any(|b| matches!(b, BookScope::Shared))
                {
                    return Err(policy_err(
                        "SHARED is an account scope and cannot be a mandatory posting book",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Returns the explicit allowed account IDs, combining `allowed_account_ids` and `rules`.
    fn allowed_accounts(&self) -> BTreeSet<&str> {
        let mut set: BTreeSet<&str> = self
            .allowed_account_ids
            .iter()
            .map(String::as_str)
            .collect();
        if let Some(rule) = &self.rules {
            set.insert(rule.stock_debit_account_id.as_str());
            set.insert(rule.payable_credit_account_id.as_str());
            if let Some(tax) = &rule.tax_debit_account_id {
                set.insert(tax.as_str());
            }
        }
        set
    }
}

/// Exact accepted-quantity control totals derived from `PrimaryDocument` lines (0 floats).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedControlTotals {
    /// Total net amount in minor units across accepted quantities.
    pub net_minor: i64,
    /// Total VAT amount in minor units across accepted quantities.
    pub vat_minor: i64,
    /// Total gross amount in minor units across accepted quantities (`net + vat`).
    pub gross_minor: i64,
}

/// Compute exact control totals for accepted quantities using wide `i128` accumulation.
pub fn compute_accepted_control_totals(
    doc: &PrimaryDocument,
    currency: CurrencyCode,
) -> Result<AcceptedControlTotals, ProblemDetails> {
    let mut net_wide: i128 = 0;
    let mut vat_wide: i128 = 0;
    let mut gross_wide: i128 = 0;
    for line in &doc.lines {
        let quantity = line.accepted_qty_scaled_11.unwrap_or(line.qty_scaled_11);
        if quantity.raw() == 0 {
            continue;
        }
        let amounts = line
            .amounts_for(quantity, currency, doc.header.minor_exponent)
            .map_err(invalid)?;
        let line_net = i128::from(amounts.net.minor);
        let line_vat = i128::from(amounts.vat.minor);
        let line_gross = i128::from(amounts.gross.minor);
        if line_net < 0 || line_vat < 0 || line_gross < 0 || line_net + line_vat != line_gross {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.posting_group_amount_mismatch",
                "Line net + vat does not equal gross for accepted quantity",
            )
            .with_status(422));
        }
        net_wide += line_net;
        vat_wide += line_vat;
        gross_wide += line_gross;
    }
    if net_wide + vat_wide != gross_wide {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.posting_group_amount_mismatch",
            "Document accepted net + vat does not equal gross",
        )
        .with_status(422));
    }
    let overflow = |_| {
        ProblemDetails::from_code(
            "aifina.ledger.posting_group_amount_mismatch",
            "Accepted document totals exceed i64 minor unit range",
        )
        .with_status(422)
    };
    Ok(AcceptedControlTotals {
        net_minor: i64::try_from(net_wide).map_err(overflow)?,
        vat_minor: i64::try_from(vat_wide).map_err(overflow)?,
        gross_minor: i64::try_from(gross_wide).map_err(overflow)?,
    })
}

/// Load and validate `primaryPostingPolicy` from `core_organization.settings`.
pub async fn load_posting_policy(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<PrimaryPostingPolicy, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;
    let raw = rows
        .first()
        .and_then(|r| r.get("settings"))
        .map(String::as_str)
        .unwrap_or("{}");
    let settings: Value = serde_json::from_str(raw).map_err(invalid)?;
    let Some(policy_val) = settings.get("primaryPostingPolicy") else {
        return Ok(PrimaryPostingPolicy::operational_only());
    };
    if policy_val.is_null() {
        return Ok(PrimaryPostingPolicy::operational_only());
    }
    let policy: PrimaryPostingPolicy = serde_json::from_value(policy_val.clone()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.ledger.invalid_posting_policy",
            format!("Invalid primaryPostingPolicy: {e}"),
        )
        .with_status(422)
    })?;
    policy.validate()?;
    Ok(policy)
}

fn bridge_for_books(mandatory_books: &[BookScope]) -> Result<ReconBridgeCode, ProblemDetails> {
    let unique: BTreeSet<BookScope> = mandatory_books.iter().copied().collect();
    let bridge = if unique.len() == 1 && unique.contains(&BookScope::Mgmt) {
        ReconBridgeCode::ScopeMgmtOnly
    } else if unique.len() == 1 && unique.contains(&BookScope::MgmtElim) {
        ReconBridgeCode::IntercompanyElimination
    } else {
        ReconBridgeCode::Identical
    };
    let emitted: BTreeSet<BookScope> = bridge.books().iter().copied().collect();
    if !unique.is_subset(&emitted) {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.invalid_posting_policy",
            "Mandatory books are not covered by a single certified ReconBridgeCode",
        )
        .with_status(422));
    }
    Ok(bridge)
}

async fn resolve_account_version(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    account_id: &str,
    date: BusinessDate,
    books: &[BookScope],
) -> Result<(PrefixedUlid, String), ProblemDetails> {
    let rows = db
        .rows(
            "SELECT v.id, a.book_scope, v.account_class
             FROM fin_account_version v
             JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id
             WHERE v.org_id=$1 AND v.account_id=$2
               AND v.valid_from<=$3 AND (v.valid_to IS NULL OR v.valid_to>$3)
               AND v.superseded_by_id IS NULL AND a.closed_on IS NULL AND v.is_postable
             ORDER BY v.valid_from DESC, v.id DESC LIMIT 1",
            vec![
                ctx.org_id.as_str().into(),
                account_id.into(),
                date.to_string().into(),
            ],
        )
        .await?;
    let row = rows.first().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.ledger.posting_group_invalid_account",
            format!("Active postable account version not found for `{account_id}`"),
        )
        .with_status(422)
    })?;
    let vid = PrefixedUlid::parse(row.get("id").ok_or_else(|| invalid("id"))?).map_err(invalid)?;
    let scope = BookScope::parse(row.get("book_scope").ok_or_else(|| invalid("book_scope"))?)?;
    if !books.iter().all(|b| scope.compatible_with_entry_book(*b)) {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.posting_group_invalid_account",
            format!("Account `{account_id}` book_scope is incompatible with mandatory books"),
        )
        .with_status(422));
    }
    let class = row
        .get("account_class")
        .ok_or_else(|| invalid("account_class"))?
        .clone();
    Ok((vid, class))
}

/// Build the base `PostingGroup` from `PrimaryPostingPolicy::rules` when configured.
pub async fn build_base_posting_group(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    date: BusinessDate,
    currency: CurrencyCode,
    policy: &PrimaryPostingPolicy,
) -> Result<Option<PostingGroup>, ProblemDetails> {
    let Some(rule) = &policy.rules else {
        return Ok(None);
    };
    if !policy.is_mandatory() {
        return Ok(None);
    }
    let totals = compute_accepted_control_totals(doc, currency)?;
    if totals.gross_minor == 0 {
        return Ok(None);
    }
    let bridge = bridge_for_books(&policy.mandatory_books)?;
    let books = bridge.books();
    let (stock_ver, stock_class) =
        resolve_account_version(db, ctx, &rule.stock_debit_account_id, date, books).await?;
    let (payable_ver, payable_class) =
        resolve_account_version(db, ctx, &rule.payable_credit_account_id, date, books).await?;
    if stock_class != payable_class {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.posting_group_invalid_account",
            "Stock and payable accounts must belong to the same account class",
        )
        .with_status(422));
    }
    let tax_ver = if totals.vat_minor > 0 {
        let tax_acc = rule.tax_debit_account_id.as_deref().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.missing_tax_account",
                "Accepted VAT is positive but taxDebitAccountId is not configured",
            )
            .with_status(422)
        })?;
        let (ver, class) = resolve_account_version(db, ctx, tax_acc, date, books).await?;
        if class != payable_class {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.posting_group_invalid_account",
                "Tax and payable accounts must belong to the same account class",
            )
            .with_status(422));
        }
        Some(ver)
    } else {
        None
    };

    let zero = Money::zero(currency);
    let make_line =
        |ver: &PrefixedUlid, side: LegSide, minor: i64| -> Result<JournalLine, ProblemDetails> {
            let amount = Money::new(minor, currency).map_err(invalid)?;
            Ok(JournalLine {
                leg: LegInput {
                    account_version_id: ver.clone(),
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
            })
        };

    let mut entries = Vec::with_capacity(books.len());
    for &book_code in books {
        let mut lines = Vec::new();
        let mut debit_refs: Vec<(u16, i64)> = Vec::new();
        if totals.net_minor > 0 {
            lines.push(make_line(&stock_ver, LegSide::Debit, totals.net_minor)?);
            debit_refs.push((
                u16::try_from(lines.len()).map_err(invalid)?,
                totals.net_minor,
            ));
        }
        if totals.vat_minor > 0 {
            let tv = tax_ver.as_ref().ok_or_else(|| invalid("tax version"))?;
            lines.push(make_line(tv, LegSide::Debit, totals.vat_minor)?);
            debit_refs.push((
                u16::try_from(lines.len()).map_err(invalid)?,
                totals.vat_minor,
            ));
        }
        lines.push(make_line(
            &payable_ver,
            LegSide::Credit,
            totals.gross_minor,
        )?);
        let credit_line_no = u16::try_from(lines.len()).map_err(invalid)?;
        let mut pairs = Vec::with_capacity(debit_refs.len());
        for (debit_line_no, minor) in debit_refs {
            pairs.push(JournalPair {
                debit_line_no,
                credit_line_no,
                base_amount: Money::new(minor, currency).map_err(invalid)?,
                nu_amount: zero,
            });
        }
        entries.push(JournalEntry {
            book_code,
            occurred_on: None,
            lines,
            pairs,
        });
    }

    Ok(Some(PostingGroup {
        document_id: Some(doc.header.id.clone()),
        economic_date: date,
        doc_signed_on: doc.header.doc_signed_on,
        occurred_on: doc.header.accepted_on.unwrap_or(date),
        edo_received_on: doc.header.edo_received_on,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: currency,
        recon_bridge_code: bridge,
        entries,
    }))
}

fn is_truthy_flag(raw: &str) -> bool {
    matches!(raw, "1" | "true" | "TRUE" | "t" | "T")
}

/// Verify sealed journal group presence, document link, mandatory books, accounts, balance, and totals.
///
/// Runs inside the active write transaction before sealing `doc_header` so any violation rolls back
/// movements, numbering, journal rows, and command receipts atomically.
pub async fn verify_mandatory_sealed_group(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &PrimaryDocument,
    date: BusinessDate,
    currency: CurrencyCode,
    policy: &PrimaryPostingPolicy,
) -> Result<usize, ProblemDetails> {
    policy.validate()?;
    let totals = compute_accepted_control_totals(doc, currency)?;
    let expected_date = date.to_string();
    let sealed_entries = db
        .rows(
            "SELECT e.id, e.document_id, e.book_code, e.functional_currency, e.economic_date
             FROM fin_journal_entry e
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
             WHERE e.org_id=$1 AND e.document_id=$2
             ORDER BY e.book_code, e.id",
            vec![ctx.org_id.as_str().into(), doc.header.id.as_str().into()],
        )
        .await?;
    require_sealed_group(sealed_entries.len())?;

    let allowed = policy.allowed_accounts();
    let mut covered_books = BTreeSet::new();
    for entry in &sealed_entries {
        let entry_id = entry.get("id").ok_or_else(|| invalid("entry.id"))?;
        let entry_doc = entry
            .get("document_id")
            .ok_or_else(|| invalid("entry.document_id"))?;
        let entry_ccy = entry
            .get("functional_currency")
            .ok_or_else(|| invalid("entry.functional_currency"))?;
        let entry_date = entry
            .get("economic_date")
            .ok_or_else(|| invalid("entry.economic_date"))?;
        if entry_doc != doc.header.id.as_str()
            || entry_ccy != currency.as_str()
            || entry_date != expected_date.as_str()
        {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.posting_group_document_mismatch",
                "Sealed journal entry metadata does not match target document",
            )
            .with_status(422));
        }
        let book = BookScope::parse(
            entry
                .get("book_code")
                .ok_or_else(|| invalid("entry.book_code"))?,
        )?;
        let lines = db
            .rows(
                "SELECT l.side, l.currency, CAST(l.amount_minor AS TEXT) AS amount_minor,
                        CAST(l.base_amount_minor AS TEXT) AS base_amount_minor,
                        v.account_id, a.book_scope, CAST(v.is_postable AS TEXT) AS is_postable,
                        COALESCE(a.closed_on, '') AS closed_on
                 FROM fin_journal_line l
                 JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
                 JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id
                 WHERE l.org_id=$1 AND l.entry_id=$2
                 ORDER BY l.line_no",
                vec![ctx.org_id.as_str().into(), entry_id.as_str().into()],
            )
            .await?;
        if lines.len() < 2 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.posting_group_invalid_line",
                "Sealed journal entry must contain at least two lines",
            )
            .with_status(422));
        }
        let mut debit_sum: i128 = 0;
        let mut credit_sum: i128 = 0;
        let mut debit_by_account: BTreeMap<String, i128> = BTreeMap::new();
        let mut credit_by_account: BTreeMap<String, i128> = BTreeMap::new();
        for line in &lines {
            let side = line.get("side").ok_or_else(|| invalid("line.side"))?;
            let line_ccy = line
                .get("currency")
                .ok_or_else(|| invalid("line.currency"))?;
            let amount: i64 = line
                .get("amount_minor")
                .ok_or_else(|| invalid("line.amount_minor"))?
                .parse()
                .map_err(invalid)?;
            let base_amount: i64 = line
                .get("base_amount_minor")
                .ok_or_else(|| invalid("line.base_amount_minor"))?
                .parse()
                .map_err(invalid)?;
            let account_id = line
                .get("account_id")
                .ok_or_else(|| invalid("line.account_id"))?;
            let scope = BookScope::parse(
                line.get("book_scope")
                    .ok_or_else(|| invalid("line.book_scope"))?,
            )?;
            let postable = line
                .get("is_postable")
                .ok_or_else(|| invalid("line.is_postable"))?;
            let closed_on = line
                .get("closed_on")
                .ok_or_else(|| invalid("line.closed_on"))?;
            if line_ccy != currency.as_str() || amount <= 0 || base_amount != amount {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.posting_group_invalid_line",
                    "Journal line has invalid currency or non-positive amount",
                )
                .with_status(422));
            }
            if !is_truthy_flag(postable)
                || !closed_on.is_empty()
                || !scope.compatible_with_entry_book(book)
                || (!allowed.is_empty() && !allowed.contains(account_id.as_str()))
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.posting_group_invalid_account",
                    format!(
                        "Journal line references disallowed or inactive account `{account_id}`"
                    ),
                )
                .with_status(422));
            }
            match side.as_str() {
                "debit" => {
                    debit_sum += i128::from(amount);
                    *debit_by_account.entry(account_id.clone()).or_default() += i128::from(amount);
                }
                "credit" => {
                    credit_sum += i128::from(amount);
                    *credit_by_account.entry(account_id.clone()).or_default() += i128::from(amount);
                }
                _ => {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.posting_group_invalid_line",
                        "Journal line side must be debit or credit",
                    )
                    .with_status(422));
                }
            }
        }
        if debit_sum <= 0 || debit_sum != credit_sum {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.posting_group_unbalanced",
                "Sealed journal entry debit and credit totals do not balance",
            )
            .with_status(422));
        }
        let expected_gross = i128::from(totals.gross_minor);
        if debit_sum != expected_gross || credit_sum != expected_gross {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.posting_group_amount_mismatch",
                format!(
                    "Sealed journal totals ({debit_sum}/{credit_sum}) do not match accepted document gross ({expected_gross})"
                ),
            )
            .with_status(422));
        }
        if let Some(rule) = &policy.rules {
            let stock_dr = debit_by_account
                .get(&rule.stock_debit_account_id)
                .copied()
                .unwrap_or(0);
            let payable_cr = credit_by_account
                .get(&rule.payable_credit_account_id)
                .copied()
                .unwrap_or(0);
            if stock_dr != i128::from(totals.net_minor) || payable_cr != expected_gross {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.posting_group_amount_mismatch",
                    "Sealed journal stock/payable legs do not match accepted net/gross totals",
                )
                .with_status(422));
            }
            if totals.vat_minor > 0 {
                let tax_dr = rule
                    .tax_debit_account_id
                    .as_ref()
                    .and_then(|acc| debit_by_account.get(acc))
                    .copied()
                    .unwrap_or(0);
                if tax_dr != i128::from(totals.vat_minor) {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.posting_group_amount_mismatch",
                        "Sealed journal tax leg does not match accepted VAT total",
                    )
                    .with_status(422));
                }
            }
        }
        covered_books.insert(book);
    }

    for required_book in &policy.mandatory_books {
        if !covered_books.contains(required_book) {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.missing_posting_book",
                format!("Mandatory book `{required_book}` has no sealed journal entry"),
            )
            .with_status(409));
        }
    }

    Ok(sealed_entries.len())
}
