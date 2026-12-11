-- SQLite STRICT guards for MonthCloseDAG (`fin_month_close_run` transitions, stage completion,
-- P&L zeroing, and per-category/channel/rate 09/77 snapshot reconciliation).

DROP TRIGGER IF EXISTS trg_sqlite_month_close_run_ins;
CREATE TRIGGER trg_sqlite_month_close_run_ins
BEFORE INSERT ON fin_month_close_run FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_MUST_START_RUNNING')
    WHERE NEW.status <> 'RUNNING' OR NEW.completed_stages_jcs <> '[]';
END;

DROP TRIGGER IF EXISTS trg_sqlite_month_close_run_upd;
CREATE TRIGGER trg_sqlite_month_close_run_upd
BEFORE UPDATE ON fin_month_close_run FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_IMMUTABLE_KEY')
    WHERE NEW.org_id IS NOT OLD.org_id
       OR NEW.book_code IS NOT OLD.book_code
       OR NEW.posting_period IS NOT OLD.posting_period
       OR NEW.is_year_reformation IS NOT OLD.is_year_reformation
       OR NEW.license_admission_epoch IS NOT OLD.license_admission_epoch
       OR NEW.input_fingerprint IS NOT OLD.input_fingerprint;
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_INVALID_TRANSITION')
    WHERE NOT (
        (OLD.status = 'RUNNING' AND NEW.status IN ('RUNNING', 'SUCCEEDED', 'FAILED_ROLLED_BACK'))
        OR (OLD.status = 'SUCCEEDED' AND NEW.status = 'SUPERSEDED')
    );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_PRECHECK_INCOMPLETE')
    WHERE NEW.status = 'SUCCEEDED'
      AND (
          json_valid(NEW.precheck_36_report_jcs) = 0
          OR COALESCE(json_extract(NEW.precheck_36_report_jcs, '$.passed'), 0) <> 1
          OR COALESCE(json_extract(NEW.precheck_36_report_jcs, '$.checksEvaluated'), 0) <> 36
      );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_STAGES_INCOMPLETE')
    WHERE NEW.status = 'SUCCEEDED'
      AND (
          json_valid(NEW.completed_stages_jcs) = 0
          OR json_type(NEW.completed_stages_jcs) <> 'array'
          OR instr(NEW.completed_stages_jcs, '"STAGE0_PRECHECK"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE1A_ASSETS"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE1B_PREPAID_DEFERRED"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE1C_VACATION_RESERVE"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE1D_AVCO_TRUE_UP"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE2_FX_REVALUATION"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE3_DOUBTFUL_DEBT"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE4_NORMATIVE_EXPENSES"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE5_COST_POOLS"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE6_ADMIN_SELLING"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE7_FINANCIAL_RESULT"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE8_CURRENT_TAX"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE9_DEFERRED_TAX"') = 0
          OR instr(NEW.completed_stages_jcs, '"STAGE10_FINALIZE"') = 0
      );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_VAT170_MISSING')
    WHERE NEW.status = 'SUCCEEDED'
      AND substr(NEW.posting_period, 6, 2) IN ('03', '06', '09', '12')
      AND (
          instr(NEW.completed_stages_jcs, '"STAGE6V_VAT_PROPORTION"') = 0
          OR NOT EXISTS (
              SELECT 1 FROM tax_vat_170_proportion_snap
              WHERE org_id = NEW.org_id AND close_run_id = NEW.id
          )
          OR EXISTS (
              SELECT 1 FROM tax_vat_170_proportion_snap
              WHERE org_id = NEW.org_id AND close_run_id = NEW.id
                AND mixed_pool_vat_19_minor > 0 AND posted_entry_id IS NULL
          )
      );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_REFORMATION_MISSING')
    WHERE NEW.status = 'SUCCEEDED'
      AND NEW.is_year_reformation = 1
      AND instr(NEW.completed_stages_jcs, '"STAGE11_YEAR_REFORMATION"') = 0;
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_PERIOD_NOT_SOFT_CLOSED')
    WHERE NEW.status = 'SUCCEEDED'
      AND NOT EXISTS (
          SELECT 1 FROM fin_period_lock
          WHERE org_id = NEW.org_id AND book_code = NEW.book_code
            AND period_id = NEW.posting_period AND lock_status = 'SOFT_CLOSED'
      );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_PNL_UNCLOSED')
    WHERE NEW.status = 'SUCCEEDED'
      AND (
          COALESCE((
              SELECT SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
              FROM fin_journal_line l
              JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
              JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
              WHERE l.org_id = NEW.org_id AND e.book_code = NEW.book_code
                AND e.posting_period = NEW.posting_period AND av.code LIKE '90.%'
          ), 0) <> 0
          OR COALESCE((
              SELECT SUM(CASE WHEN l.side = 'credit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END)
              FROM fin_journal_line l
              JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
              JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
              WHERE l.org_id = NEW.org_id AND e.book_code = NEW.book_code
                AND e.posting_period = NEW.posting_period AND av.code LIKE '90.%'
          ), 0) <> 0
          OR COALESCE((
              SELECT SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
              FROM fin_journal_line l
              JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
              JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
              WHERE l.org_id = NEW.org_id AND e.book_code = NEW.book_code
                AND e.posting_period = NEW.posting_period AND av.code LIKE '91.%'
          ), 0) <> 0
          OR COALESCE((
              SELECT SUM(CASE WHEN l.side = 'credit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END)
              FROM fin_journal_line l
              JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
              JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
              WHERE l.org_id = NEW.org_id AND e.book_code = NEW.book_code
                AND e.posting_period = NEW.posting_period AND av.code LIKE '91.%'
          ), 0) <> 0
      );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_REFORMATION_UNCLOSED')
    WHERE NEW.status = 'SUCCEEDED'
      AND NEW.is_year_reformation = 1
      AND EXISTS (
          SELECT 1
          FROM fin_journal_line l
          JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
          JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
          WHERE l.org_id = NEW.org_id AND e.book_code = NEW.book_code
            AND e.posting_period LIKE substr(NEW.posting_period, 1, 4) || '-%'
            AND (av.code LIKE '90.%' OR av.code LIKE '91.%' OR av.code LIKE '99.%')
          GROUP BY av.code
          HAVING SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END) <> 0
      );
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_FINALIZE_GUARD')
    WHERE NEW.status = 'SUCCEEDED'
      AND (
          NEW.completed_at IS NULL
          OR ABS(NEW.pbu18_identity_residual_minor) > ((NEW.pbu18_rounded_terms_count + 1) / 2)
          OR EXISTS (
              SELECT 1 FROM tax_deferred_item_snap i
              WHERE i.org_id = NEW.org_id AND i.close_run_id = NEW.id
                AND NOT EXISTS (
                    SELECT 1 FROM tax_deferred_balance_snap b
                    WHERE b.org_id = i.org_id AND b.close_run_id = i.close_run_id
                      AND b.pbu18_category = i.pbu18_category AND b.pbu18_origin = i.pbu18_origin
                      AND b.profit_tax_rate_num = i.profit_tax_rate_num AND b.profit_tax_rate_den = i.profit_tax_rate_den
                )
          )
          OR EXISTS (
              SELECT 1 FROM tax_deferred_balance_snap b
              WHERE b.org_id = NEW.org_id AND b.close_run_id = NEW.id
                AND (
                    b.target_ono_77_minor <> COALESCE((
                        SELECT SUM(CASE WHEN i.deferred_tax_minor > 0 THEN i.deferred_tax_minor ELSE 0 END)
                        FROM tax_deferred_item_snap i
                        WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                          AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                          AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
                    ), 0)
                    OR b.target_ona_09_minor <> COALESCE((
                        SELECT SUM(CASE WHEN i.deferred_tax_minor < 0 THEN -i.deferred_tax_minor ELSE 0 END)
                        FROM tax_deferred_item_snap i
                        WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                          AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                          AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
                    ), 0)
                    OR b.taxable_td_sum_minor <> COALESCE((
                        SELECT SUM(CASE WHEN i.closing_td_minor > 0 THEN i.closing_td_minor ELSE 0 END)
                        FROM tax_deferred_item_snap i
                        WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                          AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                          AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
                    ), 0)
                    OR b.deductible_td_sum_minor <> COALESCE((
                        SELECT SUM(CASE WHEN i.closing_td_minor < 0 THEN -i.closing_td_minor ELSE 0 END)
                        FROM tax_deferred_item_snap i
                        WHERE i.org_id = b.org_id AND i.close_run_id = b.close_run_id
                          AND i.pbu18_category = b.pbu18_category AND i.pbu18_origin = b.pbu18_origin
                          AND i.profit_tax_rate_num = b.profit_tax_rate_num AND i.profit_tax_rate_den = b.profit_tax_rate_den
                    ), 0)
                    OR ((b.delta_ona_09_minor <> 0 OR b.delta_ono_77_minor <> 0) AND b.posted_entry_id IS NULL)
                )
          )
      );
END;

DROP TRIGGER IF EXISTS trg_sqlite_month_close_run_del;
CREATE TRIGGER trg_sqlite_month_close_run_del
BEFORE DELETE ON fin_month_close_run FOR EACH ROW BEGIN
    SELECT RAISE(ABORT, 'ERR_MONTH_CLOSE_RUN_IMMUTABLE');
END;
