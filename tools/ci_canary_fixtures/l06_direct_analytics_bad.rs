pub fn direct_rollup_bad() -> &'static str {
    "SELECT org_id, SUM(amount_minor) FROM fin_journal_line GROUP BY org_id"
}
