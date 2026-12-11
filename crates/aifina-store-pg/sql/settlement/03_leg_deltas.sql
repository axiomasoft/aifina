-- Settlement leg validation (contiguous 1..expected_legs, post-seal append ban, UNALLOCATION mirror)
-- and relative 4-measure delta application to `fin_open_item`.

CREATE OR REPLACE FUNCTION axioma.fn_guard_settlement_leg_before()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_batch RECORD;
    v_item_book TEXT;
BEGIN
    SELECT id, book_code, batch_kind, expected_legs, reversal_of_batch_id
    INTO v_batch
    FROM public.fin_settlement_batch
    WHERE org_id = NEW.org_id AND id = NEW.batch_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_BATCH_NOT_FOUND: batch % missing', NEW.batch_id
            USING ERRCODE = '23503';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_settlement_leg x
        WHERE x.org_id = NEW.org_id AND x.batch_id = NEW.batch_id AND x.leg_no = v_batch.expected_legs
    ) THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_BATCH_SEALED: batch % already finalized at leg %', NEW.batch_id, v_batch.expected_legs
            USING ERRCODE = '23514';
    END IF;

    IF NEW.leg_no > v_batch.expected_legs THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_LEG_MISMATCH: leg_no % exceeds expected_legs %', NEW.leg_no, v_batch.expected_legs
            USING ERRCODE = '23514';
    END IF;

    IF NEW.leg_no > 1 AND NOT EXISTS (
        SELECT 1 FROM public.fin_settlement_leg prev
        WHERE prev.org_id = NEW.org_id AND prev.batch_id = NEW.batch_id AND prev.leg_no = NEW.leg_no - 1
    ) THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_LEG_SEQUENCE: leg_no % requires contiguous predecessor', NEW.leg_no
            USING ERRCODE = '23514';
    END IF;

    SELECT book_code INTO v_item_book
    FROM public.fin_open_item
    WHERE org_id = NEW.org_id AND id = NEW.open_item_id;

    IF NOT FOUND OR v_item_book <> v_batch.book_code THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_LEG_MISMATCH: open_item % book mismatch', NEW.open_item_id
            USING ERRCODE = '23514';
    END IF;

    IF v_batch.batch_kind = 'UNALLOCATION' AND NEW.delta_amount_minor <= 0 THEN
        RAISE EXCEPTION 'ERR_UNALLOCATION_SIGN: UNALLOCATION leg % must have positive delta', NEW.id
            USING ERRCODE = '23514';
    ELSIF v_batch.batch_kind <> 'UNALLOCATION' AND NEW.delta_amount_minor >= 0 THEN
        RAISE EXCEPTION 'ERR_CLEARING_SIGN: clearing leg % must have negative delta', NEW.id
            USING ERRCODE = '23514';
    END IF;

    IF v_batch.batch_kind = 'UNALLOCATION' AND NOT EXISTS (
        SELECT 1
        FROM public.fin_settlement_batch orig
        JOIN public.fin_settlement_leg l
          ON l.org_id = orig.org_id AND l.batch_id = orig.id
        WHERE orig.org_id = NEW.org_id
          AND orig.id = v_batch.reversal_of_batch_id
          AND orig.batch_kind <> 'UNALLOCATION'
          AND orig.book_code = v_batch.book_code
          AND orig.expected_legs = v_batch.expected_legs
          AND l.open_item_id = NEW.open_item_id
          AND l.leg_role = NEW.leg_role
          AND l.delta_amount_minor = -NEW.delta_amount_minor
          AND l.delta_bu_base_minor = -NEW.delta_bu_base_minor
          AND l.delta_nu_base_minor = -NEW.delta_nu_base_minor
          AND l.delta_vat_minor = -NEW.delta_vat_minor
    ) THEN
        RAISE EXCEPTION 'ERR_SETTLEMENT_LEG_MISMATCH: UNALLOCATION leg % does not invert original leg', NEW.id
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_guard_settlement_leg_before() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_guard_settlement_leg_before() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_settlement_leg_before ON public.fin_settlement_leg;
CREATE TRIGGER trg_fin_settlement_leg_before
    BEFORE INSERT ON public.fin_settlement_leg
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_settlement_leg_before();

CREATE OR REPLACE FUNCTION axioma.fn_apply_settlement_leg_delta()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_batch_kind TEXT;
BEGIN
    SELECT batch_kind INTO v_batch_kind
    FROM public.fin_settlement_batch
    WHERE org_id = NEW.org_id AND id = NEW.batch_id;

    UPDATE public.fin_open_item
    SET
        open_amount_minor  = open_amount_minor  + NEW.delta_amount_minor,
        open_bu_base_minor = open_bu_base_minor + NEW.delta_bu_base_minor,
        open_nu_base_minor = open_nu_base_minor + NEW.delta_nu_base_minor,
        open_vat_minor     = open_vat_minor     + NEW.delta_vat_minor,
        status = CASE
            WHEN open_amount_minor + NEW.delta_amount_minor = 0 THEN
                CASE WHEN v_batch_kind = 'WRITE_OFF' THEN 'WRITTEN_OFF' ELSE 'CLEARED' END
            ELSE 'OPEN'
        END,
        updated_at = NEW.created_at
    WHERE org_id = NEW.org_id AND id = NEW.open_item_id;

    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_OPEN_ITEM_NOT_FOUND: open_item % not found in org %', NEW.open_item_id, NEW.org_id
            USING ERRCODE = '23503';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_apply_settlement_leg_delta() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_apply_settlement_leg_delta() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_fin_settlement_leg_apply_delta ON public.fin_settlement_leg;
CREATE TRIGGER trg_fin_settlement_leg_apply_delta
    AFTER INSERT ON public.fin_settlement_leg
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_apply_settlement_leg_delta();
