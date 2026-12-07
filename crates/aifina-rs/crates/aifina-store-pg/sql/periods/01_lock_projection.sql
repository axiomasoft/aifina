-- Runs under the migrator's exclusive relation lock inside the journal migration.
-- Reinstalled by the journal migrator in the same transaction after filing restoration.
DROP TRIGGER IF EXISTS trg_fin_tax_period_lock_write_admission ON public.fin_tax_period_lock;
DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM pg_constraint WHERE conrelid='public.fin_tax_period_lock'::regclass
        AND conname='fin_tax_period_lock_lock_status_check'
        AND pg_get_constraintdef(oid) LIKE '%FILED_LOCKED%'
    ) THEN
        DROP TRIGGER IF EXISTS journal_tax_lock ON public.fin_tax_period_lock;
        ALTER TABLE public.fin_tax_period_lock DROP CONSTRAINT fin_tax_period_lock_lock_status_check;
        UPDATE public.fin_tax_period_lock SET lock_status='DECLARATION_FILED' WHERE lock_status='FILED_LOCKED';
        ALTER TABLE public.fin_tax_period_lock ADD CHECK (lock_status IN ('OPEN','DECLARATION_FILED','CAMERAL_CLOSED_SEALED'));
    END IF;
END $$;
