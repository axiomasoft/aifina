//! Holding contracts and posting rules shared by both storage drivers.
use crate::domain::coa::{BookScope, LegSide};
use aifina_core::{BusinessDate, CurrencyCode, OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

/// RFC 9457 error code when an elimination write targets `RSBU` or a real legal entity.
pub const ERR_RSBU_WRITE_FORBIDDEN: &str = "aifina.holding.rsbu_write_forbidden";
/// RFC 9457 error code when unresolved ICMR discrepancies block consolidated hard close.
pub const ERR_UNRESOLVED_ICMR_DIFF: &str = "aifina.holding.unresolved_icmr_diff";
/// RFC 9457 error code for holding storage errors or constraint violations.
pub const ERR_HOLDING_STORE: &str = "aifina.holding.store_error";

/// Perimeter membership row stored in `grp_perimeter`.
#[derive(Debug, Clone)]
pub struct PerimeterRow {
    /// `(id, org_id, member_org_id, root_filing_unit_id)`.
    pub ids: (PrefixedUlid, OrgId, OrgId, PrefixedUlid),
    /// Optional parent `tax_filing_unit` ID.
    pub parent_filing_unit_id: Option<PrefixedUlid>,
    /// Functional currency, virtual-elimination flag, and start date.
    pub meta: (CurrencyCode, bool, BusinessDate),
}

/// Request to persist a buyer `MIRROR_PENDING_ACCEPT` draft in `doc_draft_entry` + `grp_ic_mirror_link`.
#[derive(Debug, Clone)]
pub struct MirrorDraftInput {
    /// `(link_id, virtual_org_id, ic_link_id)`.
    pub ids: (PrefixedUlid, OrgId, PrefixedUlid),
    /// `(seller_org_id, seller_doc_id)` and `(buyer_org_id, buyer_draft_id)`.
    pub parties: ((OrgId, PrefixedUlid), (OrgId, PrefixedUlid)),
    /// `(normalized_contract_ref, proposed_fields_jcs, created_at_ms)`.
    pub payload: (String, String, i64),
}

/// ICMR pair record stored in `grp_intercompany_pair`.
#[derive(Debug, Clone)]
pub struct IcmrPairRow {
    /// `(id, virtual_org_id, ic_link_id, mirror_link_id)`.
    pub ids: (PrefixedUlid, OrgId, PrefixedUlid, Option<PrefixedUlid>),
    /// `(posting_period, vgo_class, match_status)`.
    pub keys: (String, String, String),
    /// `(seller_org_id, buyer_org_id)` and `(seller_filing_unit_id, buyer_filing_unit_id)`.
    pub orgs: ((OrgId, OrgId), (PrefixedUlid, PrefixedUlid)),
    /// Pair currency.
    pub currency: CurrencyCode,
    /// `(seller_net, seller_tax, buyer_net, buyer_deducted_tax, buyer_capitalized_tax, fx_diff, unresolved_diff)`.
    pub amounts: [i64; 7],
}

/// One balanced elimination leg persisted into `fin_journal_line` under `MGMT_ELIM`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EliminationLedgerLeg {
    /// Account version ID belonging to the virtual elimination org.
    pub account_version_id: PrefixedUlid,
    /// Debit or credit side.
    pub side: LegSide,
    /// Positive amount in minor units.
    pub amount_minor: i64,
}

/// Request to persist a sealed `MGMT_ELIM` snapshot with idempotent reversal chaining.
#[derive(Debug, Clone)]
pub struct EliminationPostInput {
    /// Virtual elimination org ID.
    pub org_id: OrgId,
    /// Target book scope (strictly `BookScope::MgmtElim`).
    pub book_scope: BookScope,
    /// `(snapshot_id, ic_pair_id)`.
    pub refs: (PrefixedUlid, PrefixedUlid),
    /// `(posting_period, vgo_class, posted_by)`.
    pub labels: (String, String, String),
    /// `(occurred_on, auto_reverse_on, currency, posted_at_ms)`.
    pub meta: (BusinessDate, Option<BusinessDate>, CurrencyCode, i64),
    /// Balanced elimination legs (`SUM(Dr) == SUM(Cr)`).
    pub legs: Vec<EliminationLedgerLeg>,
}

/// Persisted snapshot receipt returned by `post_elimination_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EliminationPostReceipt {
    /// Persisted `grp_vgo_elimination.id`.
    pub elimination_id: PrefixedUlid,
    /// Persisted snapshot ID.
    pub snapshot_id: PrefixedUlid,
    /// Prior snapshot ID reversed by this run, if any.
    pub prior_snapshot_reversal_id: Option<PrefixedUlid>,
    /// Sealed `MGMT_ELIM` journal entry ID.
    pub entry_id: PrefixedUlid,
    /// Optional reversing journal entry ID for the prior snapshot.
    pub reversal_entry_id: Option<PrefixedUlid>,
    /// Canonical JCS SHA-256 digest of the snapshot legs.
    pub payload_sha256_hex: String,
}

/// One consolidated balance row (`CONSOL = SUM(MGMT_i) + MGMT_ELIM`) aggregated by account code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidatedAccountBalance {
    /// Account code.
    pub account_code: String,
    /// Net movement across member `MGMT` books (`debit - credit`).
    pub mgmt_net_minor: i64,
    /// Net movement in `MGMT_ELIM` (`debit - credit`).
    pub elim_net_minor: i64,
    /// Consolidated net (`mgmt_net_minor + elim_net_minor`).
    pub consolidated_net_minor: i64,
}

impl EliminationPostInput {
    /// Check the ledger and the organization from the active transaction before reading pairs.
    pub fn authorize(&self, virtual_elimination: bool) -> Result<(), ProblemDetails> {
        if self.book_scope != BookScope::MgmtElim || !virtual_elimination {
            return Err(ProblemDetails::from_code(
                ERR_RSBU_WRITE_FORBIDDEN,
                "VIRTUAL_ELIMINATION + MGMT_ELIM required",
            )
            .with_status(403));
        }
        Ok(())
    }
}

/// Open intercompany differences block a hard close, including a replacement snapshot.
pub fn require_reconciled(unresolved: i64) -> Result<(), ProblemDetails> {
    if unresolved > 0 {
        return Err(ProblemDetails::from_code(
            ERR_UNRESOLVED_ICMR_DIFF,
            format!("blocked by {unresolved} UNRESOLVED_DIFF pair(s)"),
        )
        .with_status(409));
    }
    Ok(())
}

impl EliminationLedgerLeg {
    /// Reverse a persisted side only after validating the exact original leg.
    pub fn reverse(
        (id, side, amount_minor): (String, String, i64),
    ) -> Result<Self, ProblemDetails> {
        let invalid = || {
            ProblemDetails::from_code(ERR_HOLDING_STORE, "Invalid prior elimination leg")
                .with_status(500)
        };
        Ok(Self {
            account_version_id: PrefixedUlid::parse(&id).map_err(|_| invalid())?,
            side: match side.as_str() {
                "debit" => LegSide::Credit,
                "credit" => LegSide::Debit,
                _ => return Err(invalid()),
            },
            amount_minor,
        })
    }
}

#[test]
fn reversal_rejects_unknown_sides_and_preserves_signed_amounts() -> Result<(), ProblemDetails> {
    let reverse = |side: &str| {
        EliminationLedgerLeg::reverse(("acv_01J00000000000000000000051".into(), side.into(), -19))
    };
    assert_eq!(reverse("credit")?.side, LegSide::Debit);
    let credit = reverse("debit")?;
    assert_eq!((credit.side, credit.amount_minor), (LegSide::Credit, -19));
    assert_eq!(reverse("other").unwrap_err().status, 500);
    assert_eq!(require_reconciled(1).unwrap_err().status, 409);
    Ok(())
}
