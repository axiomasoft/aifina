//! Transactional SQLite `STRICT` adapter for holding perimeter, mirror drafts, ICMR,
//! sealed `MGMT_ELIM` snapshots, and `CONSOL = SUM(MGMT_i) + MGMT_ELIM` reads.

use aifina_core::{
    BusinessDate, CurrencyCode, OrgId, PrefixedUlid, ProblemDetails, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ledger::domain::coa::{BookScope, LegSide};
use aifina_org::tenancy_hierarchy::OrgKind;
use rusqlite::{Connection, OptionalExtension, params};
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

/// Persisted snapshot receipt returned by [`post_elimination_snapshot`].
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

fn require_tx(c: &Connection) -> Result<(), ProblemDetails> {
    if c.is_autocommit() {
        return Err(
            ProblemDetails::from_code(ERR_HOLDING_STORE, "active transaction required")
                .with_status(500),
        );
    }
    Ok(())
}

fn err(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(ERR_HOLDING_STORE, e.to_string()).with_status(422)
}

/// Inserts or updates a member inside `grp_perimeter`.
pub fn upsert_perimeter(c: &Connection, r: &PerimeterRow) -> Result<(), ProblemDetails> {
    require_tx(c)?;
    let ((id, org, mem, root), (cur, is_el, eff)) = (&r.ids, &r.meta);
    c.execute(
        "INSERT INTO grp_perimeter(id,org_id,member_org_id,root_filing_unit_id,parent_filing_unit_id,functional_currency,is_elimination_entity,effective_from) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(org_id,member_org_id) DO UPDATE SET root_filing_unit_id=excluded.root_filing_unit_id,parent_filing_unit_id=excluded.parent_filing_unit_id,functional_currency=excluded.functional_currency,is_elimination_entity=excluded.is_elimination_entity",
        params![id.as_str(), org.as_str(), mem.as_str(), root.as_str(), r.parent_filing_unit_id.as_ref().map(PrefixedUlid::as_str), cur.as_str(), i64::from(*is_el), eff.to_string()],
    ).map_err(err)?;
    Ok(())
}

/// Persists a buyer draft strictly as `MIRROR_PENDING_ACCEPT` in `doc_draft_entry` and `grp_ic_mirror_link`.
pub fn create_mirror_draft(c: &Connection, m: &MirrorDraftInput) -> Result<(), ProblemDetails> {
    require_tx(c)?;
    let ((id, org, link), ((so, sd), (bo, bd)), (cref, jcs, ts)) = (&m.ids, &m.parties, &m.payload);
    c.execute("INSERT INTO doc_draft_entry(id,org_id,created_at,status,source,proposed_fields,revision,bec_quarantine_flag) VALUES(?1,?2,?3,'MIRROR_PENDING_ACCEPT','intercompany_mirror',?4,1,0)", params![bd.as_str(), bo.as_str(), ts, jcs]).map_err(err)?;
    c.execute("INSERT INTO grp_ic_mirror_link(id,org_id,ic_link_id,seller_org_id,seller_doc_id,buyer_org_id,buyer_draft_id,normalized_contract_ref,mirror_status,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'MIRROR_PENDING_ACCEPT',?9)", params![id.as_str(), org.as_str(), link.as_str(), so.as_str(), sd.as_str(), bo.as_str(), bd.as_str(), cref, ts]).map_err(err)?;
    Ok(())
}

/// Inserts an ICMR pair into `grp_intercompany_pair` (DB enforces `I-ICMR-IDEMP`).
pub fn insert_icmr_pair(c: &Connection, p: &IcmrPairRow) -> Result<(), ProblemDetails> {
    require_tx(c)?;
    let ((id, org, link, mir), (per, cls, st), ((so, bo), (sf, bf)), a) =
        (&p.ids, &p.keys, &p.orgs, p.amounts);
    c.execute(
        "INSERT INTO grp_intercompany_pair(id,org_id,posting_period,ic_link_id,mirror_link_id,vgo_class,seller_org_id,buyer_org_id,seller_filing_unit_id,buyer_filing_unit_id,currency,seller_net_minor,seller_tax_minor,buyer_net_minor,buyer_deducted_tax_minor,buyer_capitalized_tax_minor,fx_cutoff_diff_91_minor,unresolved_diff_minor,match_status) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
        params![id.as_str(), org.as_str(), per, link.as_str(), mir.as_ref().map(PrefixedUlid::as_str), cls, so.as_str(), bo.as_str(), sf.as_str(), bf.as_str(), p.currency.as_str(), a[0], a[1], a[2], a[3], a[4], a[5], a[6], st],
    ).map_err(err)?;
    Ok(())
}

fn seal_entry(
    c: &Connection,
    in_: &EliminationPostInput,
    eid: &PrefixedUlid,
    desc: &str,
    legs: &[EliminationLedgerLeg],
) -> Result<(), ProblemDetails> {
    let ((per, _, by), (occ, _, cur, ts)) = (&in_.labels, &in_.meta);
    c.execute("INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code) VALUES(?1,?2,?3,?1,'MGMT_ELIM',?4,?5,?3,?6,'vgo_elimination',0,?7,?8,'INTERCOMPANY_ELIMINATION')", params![eid.as_str(), in_.org_id.as_str(), ts, occ.to_string(), per, desc, by, cur.as_str()]).map_err(err)?;
    for (idx, leg) in legs.iter().enumerate() {
        let lid = PrefixedUlid::generate("jrn").map_err(err)?;
        let side = if leg.side == LegSide::Debit {
            "debit"
        } else {
            "credit"
        };
        c.execute("INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) VALUES(?1,?2,?3,?4,'MGMT_ELIM',?5,?6,?7,?8,?9,?8,0,0,0,0,'INTERCOMPANY_ELIMINATION')", params![lid.as_str(), in_.org_id.as_str(), ts, eid.as_str(), i64::try_from(idx + 1).map_err(err)?, side, leg.account_version_id.as_str(), leg.amount_minor, cur.as_str()]).map_err(err)?;
    }
    c.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,?3,?4)",
        params![in_.org_id.as_str(), eid.as_str(), ts, by],
    )
    .map_err(err)?;
    Ok(())
}

/// Posts a sealed `MGMT_ELIM` snapshot, rejecting `RSBU`, real orgs, and unresolved ICMR diffs.
pub fn post_elimination_snapshot(
    c: &Connection,
    in_: &EliminationPostInput,
) -> Result<EliminationPostReceipt, ProblemDetails> {
    require_tx(c)?;
    let kind: Option<String> = c
        .query_row(
            "SELECT org_kind FROM core_organization WHERE id=?1",
            [in_.org_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    if in_.book_scope != BookScope::MgmtElim
        || kind.as_deref() != Some(OrgKind::VirtualElimination.as_sql_str())
    {
        return Err(ProblemDetails::from_code(
            ERR_RSBU_WRITE_FORBIDDEN,
            "VIRTUAL_ELIMINATION + MGMT_ELIM required",
        )
        .with_status(403));
    }
    let ((snap, pair), (per, cls, _), (_, rev_on, _, ts)) = (&in_.refs, &in_.labels, &in_.meta);
    let unresolved: i64 = c.query_row("SELECT COUNT(*) FROM grp_intercompany_pair WHERE org_id=?1 AND posting_period=?2 AND match_status='UNRESOLVED_DIFF'", params![in_.org_id.as_str(), per], |r| r.get(0)).map_err(err)?;
    if unresolved > 0 {
        return Err(ProblemDetails::from_code(
            ERR_UNRESOLVED_ICMR_DIFF,
            format!("blocked by {unresolved} UNRESOLVED_DIFF pair(s)"),
        )
        .with_status(409));
    }
    let prior: Option<(String, String)> = c.query_row("SELECT snapshot_id,eliminated_entry_id FROM grp_vgo_elimination WHERE org_id=?1 AND posting_period=?2 AND ic_pair_id=?3 AND vgo_class=?4 ORDER BY created_at_ms DESC,id DESC LIMIT 1", params![in_.org_id.as_str(), per, pair.as_str(), cls], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(err)?;
    let (prior_snapshot_reversal_id, reversal_entry_id) = if let Some((ps, pe)) = prior {
        let mut s = c.prepare("SELECT account_version_id,side,amount_minor FROM fin_journal_line WHERE org_id=?1 AND entry_id=?2 ORDER BY line_no ASC").map_err(err)?;
        let rows = s
            .query_map(params![in_.org_id.as_str(), &pe], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        let legs: Vec<_> = rows
            .into_iter()
            .map(|(a, side, amt)| {
                Ok(EliminationLedgerLeg {
                    account_version_id: PrefixedUlid::parse(&a).map_err(err)?,
                    side: if side == "debit" {
                        LegSide::Credit
                    } else {
                        LegSide::Debit
                    },
                    amount_minor: amt,
                })
            })
            .collect::<Result<_, ProblemDetails>>()?;
        let rid = PrefixedUlid::generate("jrn").map_err(err)?;
        seal_entry(c, in_, &rid, "Prior VGO snapshot reversal", &legs)?;
        (Some(PrefixedUlid::parse(&ps).map_err(err)?), Some(rid))
    } else {
        (None, None)
    };
    let entry_id = PrefixedUlid::generate("jrn").map_err(err)?;
    seal_entry(
        c,
        in_,
        &entry_id,
        "Holding VGO elimination snapshot",
        &in_.legs,
    )?;
    let payload_sha256_hex = jcs_sha256_hex(&in_.legs).map_err(err)?;
    let elimination_id = PrefixedUlid::generate("grp").map_err(err)?;
    c.execute("INSERT INTO grp_vgo_elimination(id,org_id,snapshot_id,prior_snapshot_reversal_id,ic_pair_id,posting_period,vgo_class,book_code,eliminated_entry_id,payload_sha256_hex,auto_reverse_on,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,'MGMT_ELIM',?8,?9,?10,?11)", params![elimination_id.as_str(), in_.org_id.as_str(), snap.as_str(), prior_snapshot_reversal_id.as_ref().map(PrefixedUlid::as_str), pair.as_str(), per, cls, entry_id.as_str(), &payload_sha256_hex, rev_on.map(|d| d.to_string()), ts]).map_err(err)?;
    Ok(EliminationPostReceipt {
        elimination_id,
        snapshot_id: snap.clone(),
        prior_snapshot_reversal_id,
        entry_id,
        reversal_entry_id,
        payload_sha256_hex,
    })
}

/// Evaluates `CONSOL = SUM(MGMT_i) + MGMT_ELIM` over sealed entries filtered by `grp_perimeter`.
///
/// The member book is picked per perimeter row so `fin_journal_entry_org_period_idx` gets
/// `(org_id, book_code, posting_period)` as its search key instead of scanning the member's history.
pub fn query_consolidated_balances(
    c: &Connection,
    virt: &OrgId,
    per: &str,
    cur: CurrencyCode,
) -> Result<Vec<ConsolidatedAccountBalance>, ProblemDetails> {
    let mut s = c.prepare("SELECT v.code, COALESCE(SUM(CASE WHEN e.book_code='MGMT' THEN CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END ELSE 0 END),0), COALESCE(SUM(CASE WHEN e.book_code='MGMT_ELIM' THEN CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END ELSE 0 END),0) FROM grp_perimeter p JOIN fin_journal_entry e ON e.org_id=p.member_org_id AND e.book_code=(CASE WHEN p.is_elimination_entity=1 THEN 'MGMT_ELIM' ELSE 'MGMT' END) JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id WHERE p.org_id=?1 AND e.posting_period=?2 AND e.functional_currency=?3 GROUP BY v.code ORDER BY v.code ASC").map_err(err)?;
    s.query_map(params![virt.as_str(), per, cur.as_str()], |r| {
        let (account_code, mgmt_net_minor, elim_net_minor): (String, i64, i64) =
            (r.get(0)?, r.get(1)?, r.get(2)?);
        Ok(ConsolidatedAccountBalance {
            account_code,
            mgmt_net_minor,
            elim_net_minor,
            consolidated_net_minor: mgmt_net_minor + elim_net_minor,
        })
    })
    .map_err(err)?
    .collect::<Result<Vec<_>, _>>()
    .map_err(err)
}

/// Computes a deterministic `BLAKE3` digest over all `RSBU` entries and lines for the given orgs.
pub fn rsbu_digest_blake3(c: &Connection, orgs: &[&OrgId]) -> Result<[u8; 32], ProblemDetails> {
    let mut rows = Vec::new();
    for o in orgs {
        let mut s = c.prepare("SELECT e.id,e.posting_period,l.line_no,l.side,l.amount_minor,l.base_amount_minor FROM fin_journal_entry e JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id WHERE e.org_id=?1 AND e.book_code='RSBU' ORDER BY e.id ASC,l.line_no ASC").map_err(err)?;
        for r in s
            .query_map([o.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })
            .map_err(err)?
        {
            rows.push(r.map_err(err)?);
        }
    }
    Ok(*blake3::hash(canonicalize_jcs_string(&rows).map_err(err)?.as_bytes()).as_bytes())
}
