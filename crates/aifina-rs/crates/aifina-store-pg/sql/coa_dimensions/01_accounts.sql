-- CoA & Dimensions Data Plane Migration Part 1/3 (PG 19):
-- Upgrades `fin_account` to `(org_id, book_scope, code)` uniqueness and extends `fin_account_version`
-- with accounting policy columns and `000.OB` bridge exclusivity, aborting on any conflict before switching.

DO $$
DECLARE
    v_bad_version TEXT;
    v_dup_key TEXT;
BEGIN
    -- 1. Pre-flight conflict validation BEFORE any schema switch.
    SELECT av.id INTO v_bad_version
    FROM public.fin_account_version av
    LEFT JOIN public.fin_account a
      ON a.org_id = av.org_id AND a.id = av.account_id
    WHERE a.id IS NULL OR a.code <> av.code
    LIMIT 1;
    IF v_bad_version IS NOT NULL THEN
        RAISE EXCEPTION 'ERR_COA_MIGRATION_CONFLICT: fin_account_version % does not match fin_account (org_id, id, code)', v_bad_version
            USING ERRCODE = '23514';
    END IF;

    SELECT av.id INTO v_bad_version
    FROM public.fin_account_version av
    WHERE av.account_kind NOT IN (
        'active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge'
    )
       OR NOT (
            (av.account_kind = 'off_balance_bridge' AND av.code = '000.OB' AND av.account_class = 'off_balance' AND av.is_postable = TRUE)
         OR (av.account_kind <> 'off_balance_bridge' AND av.code <> '000.OB')
       )
    LIMIT 1;
    IF v_bad_version IS NOT NULL THEN
        RAISE EXCEPTION 'ERR_COA_MIGRATION_CONFLICT: fin_account_version % violates account_kind or 000.OB bridge rule', v_bad_version
            USING ERRCODE = '23514';
    END IF;

    -- 2. Add `book_scope` to `fin_account` if upgrading a pre-P3.2 baseline database.
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account' AND column_name = 'book_scope'
    ) THEN
        ALTER TABLE public.fin_account
            ADD COLUMN book_scope TEXT COLLATE "C" NOT NULL DEFAULT 'RSBU'
            CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED'));
    END IF;

    -- Verify uniqueness on `(org_id, book_scope, code)` before switching index.
    SELECT org_id || ':' || book_scope || ':' || code INTO v_dup_key
    FROM public.fin_account
    GROUP BY org_id, book_scope, code
    HAVING COUNT(*) > 1
    LIMIT 1;
    IF v_dup_key IS NOT NULL THEN
        RAISE EXCEPTION 'ERR_COA_MIGRATION_CONFLICT: duplicate (org_id, book_scope, code) %', v_dup_key
            USING ERRCODE = '23505';
    END IF;

    DROP INDEX IF EXISTS public.fin_account_org_code_uq;
    CREATE UNIQUE INDEX IF NOT EXISTS fin_account_org_book_code_uq
        ON public.fin_account (org_id, book_scope, code);
    CREATE UNIQUE INDEX IF NOT EXISTS fin_account_org_id_code_uq
        ON public.fin_account (org_id, id, code);

    -- 3. Extend `fin_account_version` with policy columns & defaults.
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account_version' AND column_name = 'disallow_negative_balance'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD COLUMN disallow_negative_balance BOOLEAN NOT NULL DEFAULT FALSE;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account_version' AND column_name = 'is_tax_tracked_nu'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD COLUMN is_tax_tracked_nu BOOLEAN NOT NULL DEFAULT FALSE;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account_version' AND column_name = 'fx_reval_mode'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD COLUMN fx_reval_mode TEXT COLLATE "C" NOT NULL DEFAULT 'none';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account_version' AND column_name = 'pbu18_category'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD COLUMN pbu18_category TEXT COLLATE "C" NOT NULL DEFAULT 'excluded';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account_version' AND column_name = 'subkonto_schema'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD COLUMN subkonto_schema TEXT COLLATE "C" NOT NULL DEFAULT '{}';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'fin_account_version' AND column_name = 'reporting_role'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD COLUMN reporting_role TEXT COLLATE "C" NOT NULL DEFAULT 'none';
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_account_version'::regclass
          AND conname = 'chk_fin_account_version_kind'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD CONSTRAINT chk_fin_account_version_kind
            CHECK (account_kind IN ('active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_account_version'::regclass
          AND conname = 'chk_fin_account_version_fx_reval'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD CONSTRAINT chk_fin_account_version_fx_reval
            CHECK (fx_reval_mode IN ('none', 'monetary_spot', 'monetary_deferred_nu', 'contract_driven', 'net_foreign_investment', 'non_monetary_historical'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_account_version'::regclass
          AND conname = 'chk_fin_account_version_reporting_role'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD CONSTRAINT chk_fin_account_version_reporting_role
            CHECK (reporting_role IN ('none', 'receivable_asset', 'receivable_vat_contra', 'payable_liability', 'payable_vat_contra'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.fin_account_version'::regclass
          AND conname = 'chk_fin_account_version_bridge_000ob'
    ) THEN
        ALTER TABLE public.fin_account_version
            ADD CONSTRAINT chk_fin_account_version_bridge_000ob
            CHECK (
                (account_kind = 'off_balance_bridge' AND code = '000.OB' AND account_class = 'off_balance' AND is_postable = TRUE)
                OR (account_kind <> 'off_balance_bridge' AND code <> '000.OB')
            );
    END IF;
END $$;
