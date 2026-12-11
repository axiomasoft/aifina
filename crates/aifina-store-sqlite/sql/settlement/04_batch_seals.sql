-- SQLite STRICT batch sealing conservation check (fires on leg_no = expected_legs, paired with
-- deferred FK on fin_settlement_batch), storno unallocation guard, and `settlement_reclass` support.

DROP TRIGGER IF EXISTS trg_sqlite_fin_settlement_batch_seal;
CREATE TRIGGER trg_sqlite_fin_settlement_batch_seal
    AFTER INSERT ON fin_settlement_leg
    FOR EACH ROW
    WHEN NEW.leg_no = (
        SELECT expected_legs FROM fin_settlement_batch
        WHERE org_id = NEW.org_id AND id = NEW.batch_id
    )
BEGIN
    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_MIN_LEGS')
    WHERE EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        LEFT JOIN fin_settlement_batch orig
          ON orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
          AND (
            (SELECT COUNT(*) FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id) <> b.expected_legs
            OR ((b.batch_kind = 'WRITE_OFF' OR (b.batch_kind = 'UNALLOCATION' AND orig.batch_kind = 'WRITE_OFF')) AND b.expected_legs < 1)
            OR (NOT (b.batch_kind = 'WRITE_OFF' OR (b.batch_kind = 'UNALLOCATION' AND orig.batch_kind = 'WRITE_OFF')) AND b.expected_legs < 2)
          )
    );

    SELECT RAISE(ABORT, 'ERR_AGENCY_OWN_NETTING_FORBIDDEN')
    WHERE (
        SELECT COUNT(DISTINCT COALESCE(oi.agency_principal_party_id, '__OWN__'))
        FROM fin_settlement_leg l
        JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id
        WHERE l.org_id = NEW.org_id AND l.batch_id = NEW.batch_id
    ) > 1;

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_FX_BASIS_REQUIRED')
    WHERE EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
          AND b.fx_realized_entry_id IS NULL
          AND (
            SELECT COUNT(DISTINCT oi.currency)
            FROM fin_settlement_leg l
            JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id
            WHERE l.org_id = b.org_id AND l.batch_id = b.id
          ) > 1
    );

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_IMBALANCE')
    WHERE EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        LEFT JOIN fin_settlement_batch orig
          ON orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
          AND NOT (b.batch_kind = 'WRITE_OFF' OR (b.batch_kind = 'UNALLOCATION' AND orig.batch_kind = 'WRITE_OFF'))
          AND (
            NOT EXISTS (SELECT 1 FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.leg_role = 'DEBIT_OBLIGATION')
            OR NOT EXISTS (SELECT 1 FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.leg_role = 'CREDIT_SETTLEMENT')
            OR (
                (SELECT COUNT(DISTINCT oi.currency) FROM fin_settlement_leg l JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id WHERE l.org_id = b.org_id AND l.batch_id = b.id) = 1
                AND COALESCE((SELECT SUM(ABS(l.delta_amount_minor)) FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.leg_role = 'DEBIT_OBLIGATION'), 0)
                 <> COALESCE((SELECT SUM(ABS(l.delta_amount_minor)) FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.leg_role = 'CREDIT_SETTLEMENT'), 0)
            )
            OR (
                (SELECT COUNT(DISTINCT oi.currency) FROM fin_settlement_leg l JOIN fin_open_item oi ON oi.org_id = l.org_id AND oi.id = l.open_item_id WHERE l.org_id = b.org_id AND l.batch_id = b.id) > 1
                AND COALESCE((SELECT SUM(ABS(l.delta_bu_base_minor)) FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.leg_role = 'DEBIT_OBLIGATION'), 0)
                 <> COALESCE((SELECT SUM(ABS(l.delta_bu_base_minor)) FROM fin_settlement_leg l WHERE l.org_id = b.org_id AND l.batch_id = b.id AND l.leg_role = 'CREDIT_SETTLEMENT'), 0)
            )
          )
    );
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_line_02_storno_unalloc_guard;
CREATE TRIGGER trg_sqlite_fin_line_02_storno_unalloc_guard
    BEFORE INSERT ON fin_journal_line
    FOR EACH ROW
    WHEN NEW.storno_of_line_id IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'ERR_STORNO_REQUIRES_UNALLOCATION')
    WHERE EXISTS (
        SELECT 1 FROM fin_journal_entry e
        JOIN fin_journal_line orig ON orig.org_id = NEW.org_id AND orig.id = NEW.storno_of_line_id
        JOIN fin_open_item oi ON oi.org_id = NEW.org_id AND oi.source_entry_id = orig.entry_id
        WHERE e.org_id = NEW.org_id AND e.id = NEW.entry_id
          AND (
            (e.entry_kind = 'settlement_reclass' AND oi.item_kind IN ('AR_ADVANCE', 'AP_ADVANCE') AND oi.open_amount_minor < ABS(NEW.amount_minor))
            OR (e.entry_kind <> 'settlement_reclass' AND oi.open_amount_minor < oi.orig_amount_minor)
          )
    );
END;

DROP TRIGGER IF EXISTS journal_line_guard;
CREATE TRIGGER journal_line_guard BEFORE INSERT ON fin_journal_line FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_JOURNAL_LINE_HEADER') WHERE NOT EXISTS(
    SELECT 1 FROM fin_journal_entry e
    WHERE e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
      AND e.is_sensitive_entry=NEW.is_sensitive_entry AND e.recon_bridge_code=NEW.recon_bridge_code
      AND (
        (e.entry_kind='settlement_reclass' AND e.is_red_storno=0 AND e.reversal_of_id IS NULL AND NEW.is_red_storno=(NEW.storno_of_line_id IS NOT NULL))
        OR (e.entry_kind<>'settlement_reclass' AND e.is_red_storno=NEW.is_red_storno AND (e.reversal_of_id IS NULL)=(NEW.storno_of_line_id IS NULL))
      )
);
SELECT RAISE(ABORT,'ERR_ENTRY_ALREADY_SEALED') WHERE EXISTS(SELECT 1 FROM fin_entry_seal WHERE org_id=NEW.org_id AND entry_id=NEW.entry_id);
SELECT RAISE(ABORT,'ERR_JOURNAL_SIGN') WHERE (NEW.amount_minor=0 AND NEW.base_amount_minor=0 AND NEW.nu_amount_minor=0 AND NEW.qty_micro=0) OR ((NEW.is_red_storno AND NEW.amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.amount_minor<0) OR (NEW.is_red_storno AND NEW.base_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.base_amount_minor<0) OR (NEW.is_red_storno AND NEW.nu_amount_minor>0) OR (NOT NEW.is_red_storno AND NEW.nu_amount_minor<0) OR (NEW.is_red_storno AND NEW.qty_micro>0) OR (NOT NEW.is_red_storno AND NEW.qty_micro<0));
SELECT RAISE(ABORT,'ERR_ACCOUNT_VERSION_MISSING') WHERE NOT EXISTS(SELECT 1 FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id JOIN fin_journal_entry e ON e.org_id=NEW.org_id AND e.id=NEW.entry_id AND e.book_code=NEW.book_code
 WHERE v.org_id=NEW.org_id AND v.id=NEW.account_version_id AND v.is_postable AND a.book_scope IN ('SHARED',NEW.book_code)
 AND (NEW.storno_of_line_id IS NOT NULL OR (v.valid_from<=e.occurred_on AND (v.valid_to IS NULL OR v.valid_to>e.occurred_on) AND v.recorded_at<=e.posted_at AND (v.superseded_at IS NULL OR v.superseded_at>e.posted_at))));
SELECT RAISE(ABORT,'ERR_NU_NOT_TRACKED_ON_ACCOUNT') WHERE NEW.nu_amount_minor<>0 AND (NEW.book_code<>'RSBU' OR NOT EXISTS(SELECT 1 FROM fin_journal_entry h WHERE h.org_id=NEW.org_id AND h.id=NEW.entry_id AND h.tax_period_nu IS NOT NULL) OR NOT EXISTS(SELECT 1 FROM fin_account_version WHERE org_id=NEW.org_id AND id=NEW.account_version_id AND is_tax_tracked_nu));
SELECT RAISE(ABORT,'ERR_SENSITIVE_ASYMMETRY') WHERE NOT NEW.is_sensitive_entry AND EXISTS(SELECT 1 FROM ref_article WHERE org_id=NEW.org_id AND id=NEW.article_id AND is_sensitive);
END;

DROP TRIGGER IF EXISTS journal_consume_ceiling;
CREATE TRIGGER journal_consume_ceiling AFTER INSERT ON fin_journal_line FOR EACH ROW BEGIN
SELECT RAISE(ABORT,'ERR_STORNO_ANALYTIC_MISMATCH') WHERE NEW.storno_of_line_id IS NOT NULL AND NOT EXISTS(
 SELECT 1 FROM fin_journal_line o
 JOIN fin_entry_seal s ON s.org_id=o.org_id AND s.entry_id=o.entry_id
 JOIN fin_journal_entry e ON e.org_id=o.org_id AND e.id=NEW.entry_id AND (e.reversal_of_id=o.entry_id OR (e.entry_kind='settlement_reclass' AND NEW.is_red_storno=1))
 WHERE o.org_id=NEW.org_id AND o.id=NEW.storno_of_line_id AND o.storno_of_line_id IS NULL AND (o.side=NEW.side)=NEW.is_red_storno
 AND o.account_version_id IS NEW.account_version_id
 AND o.currency IS NEW.currency
 AND o.book_code IS NEW.book_code
 AND o.party_id IS NEW.party_id
 AND o.contract_id IS NEW.contract_id
 AND o.article_id IS NEW.article_id
 AND o.direction_id IS NEW.direction_id
 AND o.dimension_set_id IS NEW.dimension_set_id
 AND o.open_item_id IS NEW.open_item_id
 AND o.pbu18_origin IS NEW.pbu18_origin
 AND o.tax_diff_code IS NEW.tax_diff_code
 AND o.tax_calculation_id IS NEW.tax_calculation_id
 AND o.is_sensitive_entry IS NEW.is_sensitive_entry);
INSERT INTO fin_storno_ceiling(org_id,orig_line_id,book_code,cum_amount_minor,cum_base_minor,cum_nu_minor,cum_qty_micro,updated_at)
 SELECT NEW.org_id,NEW.storno_of_line_id,NEW.book_code,abs(NEW.amount_minor),abs(NEW.base_amount_minor),abs(NEW.nu_amount_minor),abs(NEW.qty_micro),NEW.created_at WHERE NEW.storno_of_line_id IS NOT NULL
 ON CONFLICT(org_id,orig_line_id) DO UPDATE SET cum_amount_minor=fin_storno_ceiling.cum_amount_minor+excluded.cum_amount_minor,
 cum_base_minor=fin_storno_ceiling.cum_base_minor+excluded.cum_base_minor,
 cum_nu_minor=fin_storno_ceiling.cum_nu_minor+excluded.cum_nu_minor,
 cum_qty_micro=fin_storno_ceiling.cum_qty_micro+excluded.cum_qty_micro,updated_at=excluded.updated_at;
SELECT RAISE(ABORT,'I3_STORNO_OVERFLOW') WHERE EXISTS(SELECT 1 FROM fin_storno_ceiling c JOIN fin_journal_line o ON o.org_id=c.org_id AND o.id=c.orig_line_id WHERE c.org_id=NEW.org_id AND c.orig_line_id=NEW.storno_of_line_id AND (c.cum_amount_minor>o.amount_minor OR c.cum_base_minor>o.base_amount_minor OR c.cum_nu_minor>o.nu_amount_minor OR c.cum_qty_micro>o.qty_micro));
END;

CREATE VIEW IF NOT EXISTS settlement_schema_version AS SELECT 1 AS version;
