//! Portable read plans executed by the organization-wide cockpit SemanticQuery adapter.

/// Month-to-date management profit for an organization, currency, date range and tax account pattern.
pub const MONTH_TO_DATE_PROFIT: &str = "SELECT CAST(COALESCE(SUM(CASE WHEN l.side='credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END),0) AS TEXT) AS profit
      FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
      JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
      JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
      WHERE e.org_id=$1 AND e.functional_currency=$2 AND e.book_code='MGMT'
      AND (a.is_pre_tax_profit OR e.recon_bridge_code='CURRENT_PROFIT_TAX' AND a.code LIKE $5)
      AND COALESCE(e.economic_date,e.occurred_on) BETWEEN $3 AND $4";

/// Reports abnormal natural balances within each sealed account, book and dimension partition.
pub const HAS_ABNORMAL_BALANCE: &str = "SELECT a.id FROM fin_account_version a JOIN fin_journal_line l ON l.org_id=a.org_id AND l.account_version_id=a.id
      JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
      WHERE e.org_id=$1 AND e.functional_currency=$2 AND COALESCE(e.economic_date,e.occurred_on)<=$3 AND a.account_kind IN ('active','passive')
      GROUP BY a.id,a.account_kind,e.book_code,l.dimension_set_id
      HAVING SUM(CASE WHEN (l.side='debit' AND a.account_kind='active') OR (l.side='credit' AND a.account_kind='passive')
        THEN l.base_amount_minor ELSE -l.base_amount_minor END)<0 LIMIT 1";
