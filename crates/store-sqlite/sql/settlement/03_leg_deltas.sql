-- SQLite STRICT settlement leg validation (contiguous 1..expected_legs, post-seal append ban,
-- UNALLOCATION exact 4-measure mirror) and atomic relative delta update to `fin_open_item`.

DROP TRIGGER IF EXISTS trg_sqlite_fin_settlement_leg_before;
CREATE TRIGGER trg_sqlite_fin_settlement_leg_before
    BEFORE INSERT ON fin_settlement_leg
    FOR EACH ROW
BEGIN
    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_BATCH_NOT_FOUND')
    WHERE NOT EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
    );

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_BATCH_SEALED')
    WHERE EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        JOIN fin_settlement_leg x
          ON x.org_id = b.org_id AND x.batch_id = b.id AND x.leg_no = b.expected_legs
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
    );

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_LEG_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id
          AND NEW.leg_no > b.expected_legs
    );

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_LEG_SEQUENCE')
    WHERE NEW.leg_no > 1
      AND NOT EXISTS (
        SELECT 1 FROM fin_settlement_leg prev
        WHERE prev.org_id = NEW.org_id AND prev.batch_id = NEW.batch_id AND prev.leg_no = NEW.leg_no - 1
      );

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_LEG_MISMATCH')
    WHERE NOT EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        JOIN fin_open_item oi ON oi.org_id = b.org_id AND oi.id = NEW.open_item_id
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id AND oi.book_code = b.book_code
    );

    SELECT RAISE(ABORT, 'ERR_UNALLOCATION_SIGN')
    WHERE NEW.delta_amount_minor <= 0
      AND EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id AND b.batch_kind = 'UNALLOCATION'
      );

    SELECT RAISE(ABORT, 'ERR_CLEARING_SIGN')
    WHERE NEW.delta_amount_minor >= 0
      AND EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id AND b.batch_kind <> 'UNALLOCATION'
      );

    SELECT RAISE(ABORT, 'ERR_SETTLEMENT_LEG_MISMATCH')
    WHERE EXISTS (
        SELECT 1 FROM fin_settlement_batch b
        WHERE b.org_id = NEW.org_id AND b.id = NEW.batch_id AND b.batch_kind = 'UNALLOCATION'
          AND NOT EXISTS (
            SELECT 1 FROM fin_settlement_batch orig
            JOIN fin_settlement_leg l ON l.org_id = orig.org_id AND l.batch_id = orig.id
            WHERE orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
              AND orig.batch_kind <> 'UNALLOCATION'
              AND orig.book_code = b.book_code
              AND orig.expected_legs = b.expected_legs
              AND l.open_item_id = NEW.open_item_id
              AND l.leg_role = NEW.leg_role
              AND l.delta_amount_minor = -NEW.delta_amount_minor
              AND l.delta_bu_base_minor = -NEW.delta_bu_base_minor
              AND l.delta_nu_base_minor = -NEW.delta_nu_base_minor
              AND l.delta_vat_minor = -NEW.delta_vat_minor
          )
    );
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_settlement_leg_apply_delta;
CREATE TRIGGER trg_sqlite_fin_settlement_leg_apply_delta
    AFTER INSERT ON fin_settlement_leg
    FOR EACH ROW
BEGIN
    UPDATE fin_open_item
    SET
        open_amount_minor  = open_amount_minor  + NEW.delta_amount_minor,
        open_bu_base_minor = open_bu_base_minor + NEW.delta_bu_base_minor,
        open_nu_base_minor = open_nu_base_minor + NEW.delta_nu_base_minor,
        open_vat_minor     = open_vat_minor     + NEW.delta_vat_minor,
        status = CASE
            WHEN open_amount_minor + NEW.delta_amount_minor = 0 THEN
                CASE
                    WHEN (SELECT batch_kind FROM fin_settlement_batch WHERE org_id = NEW.org_id AND id = NEW.batch_id) = 'WRITE_OFF'
                    THEN 'WRITTEN_OFF'
                    ELSE 'CLEARED'
                END
            ELSE 'OPEN'
        END,
        updated_at = NEW.created_at
    WHERE org_id = NEW.org_id AND id = NEW.open_item_id;
END;
