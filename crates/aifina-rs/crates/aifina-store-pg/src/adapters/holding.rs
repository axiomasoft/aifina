//! PG 19 `TenantTx` (8-GUC) holding elimination writer and `ROLLUP`/`CUBE` consolidation reads.

use aifina_core::{CurrencyCode, OrgId, PrefixedUlid, ProblemDetails, jcs_sha256_hex};
use aifina_ledger::domain::coa::{BookScope, LegSide};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_store_sqlite::adapters::holding::{
    ERR_RSBU_WRITE_FORBIDDEN, ERR_UNRESOLVED_ICMR_DIFF, EliminationLedgerLeg, EliminationPostInput,
    EliminationPostReceipt,
};
use sqlx::{AssertSqlSafe, Row};

use crate::{PgStoreError, TenantTx};

// The member book is chosen per perimeter row (`CASE` on `is_elimination_entity`) so the planner
// gets an index condition on `fin_journal_entry_org_period_idx (org_id, book_code, posting_period)`
// for each member; the former `(NOT elim AND MGMT) OR (elim AND MGMT_ELIM)` filter could not be
// pushed into the index and degraded to a scan of every tenant's `fin_entry_seal`. Lines are summed
// per account version before the `fin_account_version` join so the join and the grouping sets run
// over the aggregated rows; the seal is a semi-join because only its existence matters.
macro_rules! consol_sql {
    ($mode:literal) => {
        concat!(
            "WITH member_lines AS (SELECT p.root_filing_unit_id, e.org_id, l.account_version_id, ",
            "SUM(CASE WHEN e.book_code='MGMT' THEN CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END ELSE 0 END) AS mgmt_minor, ",
            "SUM(CASE WHEN e.book_code='MGMT_ELIM' THEN CASE WHEN l.side='debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END ELSE 0 END) AS elim_minor ",
            "FROM public.grp_perimeter p ",
            "JOIN public.fin_journal_entry e ON e.org_id=p.member_org_id ",
            "AND e.book_code=(CASE WHEN p.is_elimination_entity THEN 'MGMT_ELIM' ELSE 'MGMT' END) ",
            "JOIN public.fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id ",
            "WHERE p.org_id=$1 AND e.posting_period=$2 AND e.functional_currency=$3 ",
            "AND EXISTS (SELECT 1 FROM public.fin_entry_seal s WHERE s.org_id=e.org_id AND s.entry_id=e.id) ",
            "GROUP BY p.root_filing_unit_id, e.org_id, l.account_version_id) ",
            "SELECT GROUPING(m.root_filing_unit_id, m.org_id, v.code)::INTEGER AS grp_mask, ",
            "m.root_filing_unit_id, m.org_id AS member_org_id, v.code AS account_code, ",
            "COALESCE(SUM(m.mgmt_minor),0)::BIGINT AS mgmt_net_minor, ",
            "COALESCE(SUM(m.elim_minor),0)::BIGINT AS elim_net_minor ",
            "FROM member_lines m JOIN public.fin_account_version v ON v.org_id=m.org_id AND v.id=m.account_version_id ",
            "GROUP BY ", $mode, " (m.root_filing_unit_id, m.org_id, v.code) ",
            "ORDER BY grp_mask ASC, m.root_filing_unit_id NULLS LAST, m.org_id NULLS LAST, v.code NULLS LAST"
        )
    };
}

/// PG 19 hierarchical `ROLLUP` consolidation query (`CONSOL = SUM(MGMT_i) + MGMT_ELIM`).
pub const CONSOLIDATED_ROLLUP_SQL: &str = consol_sql!("ROLLUP");
/// PG 19 full `CUBE` consolidation query (`CONSOL = SUM(MGMT_i) + MGMT_ELIM`).
pub const CONSOLIDATED_CUBE_SQL: &str = consol_sql!("CUBE");

/// One PG 19 `ROLLUP`/`CUBE` consolidated row with exact `i64` minor-unit totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgConsolidatedRollupRow {
    /// PG `GROUPING(filing_unit, org, account)` bitmask.
    pub grp_mask: i32,
    /// Optional grouping keys `(filing_unit_id, member_org_id, account_code)`.
    pub keys: (Option<String>, Option<String>, Option<String>),
    /// `(mgmt_net_minor, elim_net_minor, consolidated_net_minor)`.
    pub totals_minor: (i64, i64, i64),
}

fn pg_err(e: impl ToString) -> ProblemDetails {
    PgStoreError::Backend(e.to_string()).to_problem_details()
}

/// Evaluates PG 19 `ROLLUP` or `CUBE` consolidation strictly inside an 8-GUC [`TenantTx`].
pub async fn query_consolidated_rollup(
    tx: &mut TenantTx<'_>,
    virt: &OrgId,
    per: &str,
    cur: CurrencyCode,
    cube: bool,
) -> Result<Vec<PgConsolidatedRollupRow>, ProblemDetails> {
    let sql = if cube {
        CONSOLIDATED_CUBE_SQL
    } else {
        CONSOLIDATED_ROLLUP_SQL
    };
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(virt.as_str())
        .bind(per)
        .bind(cur.as_str())
        .fetch_all(tx.conn())
        .await
        .map_err(pg_err)?;
    rows.into_iter()
        .map(|r| {
            let (m, e): (i64, i64) = (
                r.try_get("mgmt_net_minor").map_err(pg_err)?,
                r.try_get("elim_net_minor").map_err(pg_err)?,
            );
            Ok(PgConsolidatedRollupRow {
                grp_mask: r.try_get("grp_mask").map_err(pg_err)?,
                keys: (
                    r.try_get("root_filing_unit_id").map_err(pg_err)?,
                    r.try_get("member_org_id").map_err(pg_err)?,
                    r.try_get("account_code").map_err(pg_err)?,
                ),
                totals_minor: (m, e, m + e),
            })
        })
        .collect()
}

async fn seal_pg(
    tx: &mut TenantTx<'_>,
    in_: &EliminationPostInput,
    eid: &PrefixedUlid,
    desc: &str,
    legs: &[EliminationLedgerLeg],
) -> Result<(), ProblemDetails> {
    let ((per, _, by), (occ, _, cur, ts)) = (&in_.labels, &in_.meta);
    sqlx::query("INSERT INTO public.fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code) VALUES($1,$2,$3,$1,'MGMT_ELIM',$4,$5,$3,$6,'vgo_elimination',FALSE,$7,$8,'INTERCOMPANY_ELIMINATION')").bind(eid.as_str()).bind(in_.org_id.as_str()).bind(ts).bind(occ.to_string()).bind(per).bind(desc).bind(by).bind(cur.as_str()).execute(tx.conn()).await.map_err(pg_err)?;
    for (idx, leg) in legs.iter().enumerate() {
        let lid = PrefixedUlid::generate("jrn").map_err(pg_err)?;
        let side = if leg.side == LegSide::Debit {
            "debit"
        } else {
            "credit"
        };
        sqlx::query("INSERT INTO public.fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) VALUES($1,$2,$3,$4,'MGMT_ELIM',$5,$6,$7,$8,$9,$8,0,FALSE,FALSE,0,'INTERCOMPANY_ELIMINATION')").bind(lid.as_str()).bind(in_.org_id.as_str()).bind(ts).bind(eid.as_str()).bind(i64::try_from(idx + 1).map_err(pg_err)?).bind(side).bind(leg.account_version_id.as_str()).bind(leg.amount_minor).bind(cur.as_str()).execute(tx.conn()).await.map_err(pg_err)?;
    }
    sqlx::query("INSERT INTO public.fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES($1,$2,$3,$4)").bind(in_.org_id.as_str()).bind(eid.as_str()).bind(ts).bind(by).execute(tx.conn()).await.map_err(pg_err)?;
    Ok(())
}

/// Posts a sealed `MGMT_ELIM` snapshot strictly inside an 8-GUC [`TenantTx`].
pub async fn post_elimination_snapshot(
    tx: &mut TenantTx<'_>,
    in_: &EliminationPostInput,
) -> Result<EliminationPostReceipt, ProblemDetails> {
    let kind: Option<String> =
        sqlx::query_scalar("SELECT org_kind FROM public.core_organization WHERE id=$1")
            .bind(in_.org_id.as_str())
            .fetch_optional(tx.conn())
            .await
            .map_err(pg_err)?;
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
    let unresolved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.grp_intercompany_pair WHERE org_id=$1 AND posting_period=$2 AND match_status='UNRESOLVED_DIFF'").bind(in_.org_id.as_str()).bind(per).fetch_one(tx.conn()).await.map_err(pg_err)?;
    if unresolved > 0 {
        return Err(ProblemDetails::from_code(
            ERR_UNRESOLVED_ICMR_DIFF,
            format!("blocked by {unresolved} UNRESOLVED_DIFF pair(s)"),
        )
        .with_status(409));
    }
    let prior: Option<(String, String)> = sqlx::query_as("SELECT snapshot_id,eliminated_entry_id FROM public.grp_vgo_elimination WHERE org_id=$1 AND posting_period=$2 AND ic_pair_id=$3 AND vgo_class=$4 ORDER BY created_at_ms DESC,id DESC LIMIT 1").bind(in_.org_id.as_str()).bind(per).bind(pair.as_str()).bind(cls).fetch_optional(tx.conn()).await.map_err(pg_err)?;
    let (prior_snapshot_reversal_id, reversal_entry_id) = if let Some((ps, pe)) = prior {
        let rows: Vec<(String, String, i64)> = sqlx::query_as("SELECT account_version_id,side,amount_minor FROM public.fin_journal_line WHERE org_id=$1 AND entry_id=$2 ORDER BY line_no ASC").bind(in_.org_id.as_str()).bind(&pe).fetch_all(tx.conn()).await.map_err(pg_err)?;
        let legs: Vec<_> = rows
            .into_iter()
            .map(|(a, s, amt)| {
                Ok(EliminationLedgerLeg {
                    account_version_id: PrefixedUlid::parse(&a).map_err(pg_err)?,
                    side: if s == "debit" {
                        LegSide::Credit
                    } else {
                        LegSide::Debit
                    },
                    amount_minor: amt,
                })
            })
            .collect::<Result<_, ProblemDetails>>()?;
        let rid = PrefixedUlid::generate("jrn").map_err(pg_err)?;
        seal_pg(tx, in_, &rid, "Prior VGO snapshot reversal", &legs).await?;
        (Some(PrefixedUlid::parse(&ps).map_err(pg_err)?), Some(rid))
    } else {
        (None, None)
    };
    let entry_id = PrefixedUlid::generate("jrn").map_err(pg_err)?;
    seal_pg(
        tx,
        in_,
        &entry_id,
        "Holding VGO elimination snapshot",
        &in_.legs,
    )
    .await?;
    let payload_sha256_hex = jcs_sha256_hex(&in_.legs).map_err(pg_err)?;
    let elimination_id = PrefixedUlid::generate("grp").map_err(pg_err)?;
    sqlx::query("INSERT INTO public.grp_vgo_elimination(id,org_id,snapshot_id,prior_snapshot_reversal_id,ic_pair_id,posting_period,vgo_class,book_code,eliminated_entry_id,payload_sha256_hex,auto_reverse_on,created_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7,'MGMT_ELIM',$8,$9,$10,$11)").bind(elimination_id.as_str()).bind(in_.org_id.as_str()).bind(snap.as_str()).bind(prior_snapshot_reversal_id.as_ref().map(PrefixedUlid::as_str)).bind(pair.as_str()).bind(per).bind(cls).bind(entry_id.as_str()).bind(&payload_sha256_hex).bind(rev_on.map(|d| d.to_string())).bind(ts).execute(tx.conn()).await.map_err(pg_err)?;
    Ok(EliminationPostReceipt {
        elimination_id,
        snapshot_id: snap.clone(),
        prior_snapshot_reversal_id,
        entry_id,
        reversal_entry_id,
        payload_sha256_hex,
    })
}

#[cfg(test)]
mod tests {
    use super::{CONSOLIDATED_CUBE_SQL, CONSOLIDATED_ROLLUP_SQL};
    use aifina_licensing::op_registry::{
        OperationLicenseClass, classify_command_operation, classify_http_operation,
    };
    use aifina_schema_gen::{DualDbDdlCompiler, holding_tables::HOLDING_TABLES};

    #[test]
    fn pg_register_rls_rollup_and_slot_entitlement() -> Result<(), Box<dyn std::error::Error>> {
        let regs: Vec<_> = crate::control_plane::migrations::data_plane_registers().collect();
        for name in HOLDING_TABLES {
            let ddl =
                DualDbDdlCompiler::compile_pg19(regs.iter().find(|t| t.name == name).ok_or(name)?)?;
            assert!(ddl.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
            )));
        }
        for (sql, clause) in [
            (CONSOLIDATED_ROLLUP_SQL, "GROUP BY ROLLUP"),
            (CONSOLIDATED_CUBE_SQL, "GROUP BY CUBE"),
        ] {
            assert!(
                sql.contains(clause)
                    && sql.contains("GROUPING(")
                    && sql.contains("grp_perimeter")
                    && !sql.to_ascii_lowercase().contains("duckdb")
                    && !sql.contains("SET ")
                    && !sql.contains("RSBU")
            );
        }
        let exp = OperationLicenseClass::StatutoryCompletion {
            slot_hint: Some("conf:holding_vgo"),
        };
        assert_eq!(
            (
                classify_http_operation("POST", "/api/v1/ledger/holding/eliminate"),
                classify_command_operation("ledger.holding.consolidate")
            ),
            (exp, exp)
        );
        Ok(())
    }
}
