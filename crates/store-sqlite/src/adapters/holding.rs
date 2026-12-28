//! Transactional SQLite `STRICT` adapter for holding perimeter, mirror drafts, ICMR,
//! sealed `MGMT_ELIM` snapshots, and `CONSOL = SUM(MGMT_i) + MGMT_ELIM` reads.

use aifina_core::{
    CurrencyCode, OrgId, PrefixedUlid, ProblemDetails, canonicalize_jcs_string, jcs_sha256_hex,
};
pub use aifina_ledger::adapters::holding::*;
use aifina_ledger::domain::coa::LegSide;
use aifina_org::tenancy_hierarchy::OrgKind;
use rusqlite::{Connection, OptionalExtension, params};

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
    in_.authorize(kind.as_deref() == Some(OrgKind::VirtualElimination.as_sql_str()))?;
    let ((snap, pair), (per, cls, _), (_, rev_on, _, ts)) = (&in_.refs, &in_.labels, &in_.meta);
    let unresolved: i64 = c.query_row("SELECT COUNT(*) FROM grp_intercompany_pair WHERE org_id=?1 AND posting_period=?2 AND match_status='UNRESOLVED_DIFF'", params![in_.org_id.as_str(), per], |r| r.get(0)).map_err(err)?;
    require_reconciled(unresolved)?;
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
        let legs = rows
            .into_iter()
            .map(EliminationLedgerLeg::reverse)
            .collect::<Result<Vec<_>, _>>()?;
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
