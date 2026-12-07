-- Upgrade P3.4 `fin_open_item` CHECK constraints to permit monetary FX revaluation growth up to MAX_GL_MINOR
-- while preserving `open <= orig` for domestic RUB items and non-monetary advances.

DO $$
DECLARE
    v_con RECORD;
BEGIN
    FOR v_con IN
        SELECT conname
        FROM pg_constraint
        WHERE conrelid = 'public.fin_open_item'::regclass
          AND contype = 'c'
          AND (
              pg_get_constraintdef(oid) LIKE '%open_bu_base_minor <= orig_bu_base_minor%'
              OR pg_get_constraintdef(oid) LIKE '%open_nu_base_minor <= orig_nu_base_minor%'
          )
          AND pg_get_constraintdef(oid) NOT LIKE '%fx_settlement_mode%'
    LOOP
        EXECUTE format('ALTER TABLE public.fin_open_item DROP CONSTRAINT IF EXISTS %I', v_con.conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_open_item'::regclass
          AND conname = 'chk_fin_open_item_fx_base_bounds'
    ) THEN
        ALTER TABLE public.fin_open_item
            ADD CONSTRAINT chk_fin_open_item_fx_base_bounds
            CHECK (
                open_bu_base_minor >= 0 AND open_bu_base_minor <= 999999999999999
                AND open_nu_base_minor >= 0 AND open_nu_base_minor <= 999999999999999
                AND (
                    ((fx_settlement_mode = 'NONE' OR item_kind IN ('AR_ADVANCE', 'AP_ADVANCE'))
                     AND open_bu_base_minor <= orig_bu_base_minor
                     AND open_nu_base_minor <= orig_nu_base_minor)
                    OR (fx_settlement_mode <> 'NONE' AND item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE'))
                )
            );
    END IF;
END
$$;
