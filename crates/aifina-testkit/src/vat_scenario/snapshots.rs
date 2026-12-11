//! Persisted Art. 170 snapshot checks shared by fresh and reopened database fixtures.

use aifina_core::OrgId;

/// Exercise the fresh schema's disabled election and allocation constraints before first use.
pub fn fresh_snapshot_sql(org: &OrgId) -> String {
    format!(
        "INSERT INTO fin_month_close_run(id,org_id,book_code,posting_period,input_fingerprint,status,started_at)
         VALUES('mcr_01J0000000000000000000041F','{org}','RSBU','2026-03','{}','RUNNING',1000);
         INSERT INTO tax_vat_170_proportion_snap(
             id,org_id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,
             direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,
             exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,
             deductible_6802_minor,capitalized_cost_minor,created_at)
         VALUES('tax_01J0000000000000000000041F','{org}','mcr_01J0000000000000000000041F',
             '2026-Q1',80,20,42,0,1000,42000,FALSE,100,80,20,1000);",
        "3".repeat(64)
    )
}

/// Count the WASM-driven close's disabled election and its matching RU proportion.
pub const UNELECTED_CLOSE_COUNT: &str = "
    SELECT COUNT(*) FROM tax_vat_170_proportion_snap s
    JOIN ru_vat_separate_prop p ON (p.org_id, p.stage_6v_snap_id) = (s.org_id, s.id)
    JOIN fin_month_close_run r ON (r.org_id, r.id) = (s.org_id, s.close_run_id)
    WHERE s.org_id=$1 AND s.vat_period='2026-Q1' AND r.posting_period='2026-03'
      AND s.exempt_cost_share_ppm=42000 AND NOT s.barrier_5pct_passed
      AND s.deductible_6802_minor=5780000 AND s.capitalized_cost_minor=1820000
      AND s.deductible_6802_minor=p.vat_deducted_minor AND s.capitalized_cost_minor=p.vat_to_cost_minor";
