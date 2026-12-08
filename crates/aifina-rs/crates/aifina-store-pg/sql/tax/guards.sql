CREATE OR REPLACE FUNCTION axioma.tax_check_posting_period() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
DECLARE state text;
BEGIN
    SELECT lock_status INTO STRICT state FROM public.tax_period_lock
    WHERE org_id = NEW.org_id AND filing_unit_id = NEW.filing_unit_id
        AND reporting_period = NEW.reporting_period FOR SHARE;
    IF state = 'FILED_LOCKED' OR EXISTS (
        SELECT 1 FROM public.fin_tax_period_lock WHERE org_id = NEW.org_id
        AND filing_unit_id = NEW.filing_unit_id AND period_id = NEW.reporting_period AND lock_status <> 'OPEN'
    ) THEN RAISE EXCEPTION 'aifina.tax.period_locked' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END $$;
DROP TRIGGER IF EXISTS trg_tax_ledger_block_locked ON tax_ledger_entry;
CREATE TRIGGER trg_tax_ledger_block_locked BEFORE INSERT ON tax_ledger_entry
FOR EACH ROW EXECUTE FUNCTION axioma.tax_check_posting_period();
DROP TRIGGER IF EXISTS trg_tax_filed_immutable ON tax_period_lock;
CREATE TRIGGER trg_tax_filed_immutable BEFORE UPDATE OR DELETE ON tax_period_lock
FOR EACH ROW WHEN (OLD.lock_status='FILED_LOCKED') EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_tax_pack_install_no_delete ON tax_pack_install;
CREATE TRIGGER trg_tax_pack_install_no_delete BEFORE DELETE ON tax_pack_install
FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_tax_pack_content_immutable ON tax_pack_install;
CREATE TRIGGER trg_tax_pack_content_immutable
BEFORE UPDATE OF id,org_id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,
    signature_ed25519,plugin_abi_version,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,
    module_bytes,pack_bytes,trust_state_jcs ON tax_pack_install
FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
