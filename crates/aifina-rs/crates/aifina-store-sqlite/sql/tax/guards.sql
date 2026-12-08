CREATE TRIGGER IF NOT EXISTS trg_tax_ledger_block_locked BEFORE INSERT ON tax_ledger_entry
WHEN NOT EXISTS (SELECT 1 FROM tax_period_lock WHERE org_id = NEW.org_id
    AND filing_unit_id = NEW.filing_unit_id AND reporting_period = NEW.reporting_period AND lock_status <> 'FILED_LOCKED')
OR EXISTS (SELECT 1 FROM fin_tax_period_lock WHERE org_id = NEW.org_id AND filing_unit_id = NEW.filing_unit_id
    AND period_id = NEW.reporting_period AND lock_status <> 'OPEN')
BEGIN SELECT RAISE(ABORT,'aifina.tax.period_locked'); END;
CREATE TRIGGER IF NOT EXISTS trg_tax_filed_immutable BEFORE UPDATE ON tax_period_lock
WHEN OLD.lock_status='FILED_LOCKED' BEGIN SELECT RAISE(ABORT,'aifina.tax.period_locked'); END;
CREATE TRIGGER IF NOT EXISTS trg_tax_lock_no_delete BEFORE DELETE ON tax_period_lock
BEGIN SELECT RAISE(ABORT,'aifina.tax.period_locked'); END;
CREATE TRIGGER IF NOT EXISTS trg_tax_pack_install_no_delete BEFORE DELETE ON tax_pack_install
BEGIN SELECT RAISE(ABORT,'aifina.tax.pack_immutable'); END;
CREATE TRIGGER IF NOT EXISTS trg_tax_pack_content_immutable
BEFORE UPDATE OF id,org_id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,
    signature_ed25519,plugin_abi_version,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,
    module_bytes,pack_bytes,trust_state_jcs ON tax_pack_install
BEGIN SELECT RAISE(ABORT,'aifina.tax.pack_immutable'); END;
