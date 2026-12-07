-- CoA & Dimensions Data Plane Migration Part 3/3 (SQLite STRICT):
-- Full-column supersede guard, identity-code binding (`fin_account_version` <-> `fin_account`),
-- `000.OB` bridge exclusivity, `fin_dimension_set_entry` bijection, and hot-slot FK guards.

DROP TRIGGER IF EXISTS trg_sqlite_fin_account_version_supersede_only;
CREATE TRIGGER trg_sqlite_fin_account_version_supersede_only
BEFORE UPDATE ON fin_account_version FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.superseded_at IS NULL
  OR NEW.id IS NOT OLD.id
  OR NEW.org_id IS NOT OLD.org_id
  OR NEW.created_at IS NOT OLD.created_at
  OR NEW.account_id IS NOT OLD.account_id
  OR NEW.code IS NOT OLD.code
  OR NEW.account_class IS NOT OLD.account_class
  OR NEW.account_kind IS NOT OLD.account_kind
  OR NEW.is_postable IS NOT OLD.is_postable
  OR NEW.name_i18n IS NOT OLD.name_i18n
  OR NEW.parent_path IS NOT OLD.parent_path
  OR NEW.valid_from IS NOT OLD.valid_from
  OR NEW.valid_to IS NOT OLD.valid_to
  OR NEW.recorded_at IS NOT OLD.recorded_at
  OR NEW.disallow_negative_balance IS NOT OLD.disallow_negative_balance
  OR NEW.is_tax_tracked_nu IS NOT OLD.is_tax_tracked_nu
  OR NEW.fx_reval_mode IS NOT OLD.fx_reval_mode
  OR NEW.pbu18_category IS NOT OLD.pbu18_category
  OR NEW.subkonto_schema IS NOT OLD.subkonto_schema
  OR NEW.reporting_role IS NOT OLD.reporting_role
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_account_version_bind_identity;
CREATE TRIGGER trg_sqlite_fin_account_version_bind_identity
BEFORE INSERT ON fin_account_version FOR EACH ROW
BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM fin_account a
        WHERE a.org_id = NEW.org_id AND a.id = NEW.account_id AND a.code = NEW.code
    ) THEN RAISE(ABORT, 'ERR_ACCOUNT_IDENTITY_MISMATCH') END;

    SELECT CASE WHEN NEW.account_kind NOT IN (
        'active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge'
    ) THEN RAISE(ABORT, 'ERR_INVALID_ACCOUNT_KIND') END;

    SELECT CASE WHEN NEW.fx_reval_mode NOT IN (
        'none', 'monetary_spot', 'monetary_deferred_nu', 'contract_driven', 'net_foreign_investment', 'non_monetary_historical'
    ) THEN RAISE(ABORT, 'ERR_INVALID_FX_REVAL_MODE') END;

    SELECT CASE WHEN NEW.reporting_role NOT IN (
        'none', 'receivable_asset', 'receivable_vat_contra', 'payable_liability', 'payable_vat_contra'
    ) THEN RAISE(ABORT, 'ERR_INVALID_REPORTING_ROLE') END;

    SELECT CASE WHEN NOT (
        (NEW.account_kind = 'off_balance_bridge' AND NEW.code = '000.OB' AND NEW.account_class = 'off_balance' AND NEW.is_postable = 1)
        OR (NEW.account_kind <> 'off_balance_bridge' AND NEW.code <> '000.OB')
    ) THEN RAISE(ABORT, 'ERR_INVALID_OFF_BALANCE_BRIDGE') END;
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_account_restrict_del;
CREATE TRIGGER trg_sqlite_fin_account_restrict_del
BEFORE DELETE ON fin_account FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM fin_account_version av
    WHERE av.org_id = OLD.org_id AND av.account_id = OLD.id
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_ACCOUNT_HAS_VERSIONS');
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_dim_entry_bijection;
CREATE TRIGGER trg_sqlite_fin_dim_entry_bijection
BEFORE INSERT ON fin_dimension_set_entry FOR EACH ROW
BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM fin_dimension_set s
        WHERE s.org_id = NEW.org_id
          AND s.id = NEW.dimension_set_id
          AND json_extract(s.dims_jcs, '$.' || NEW.dim_type_code) IS NEW.target_ulid
    ) THEN RAISE(ABORT, 'ERR_DIMENSION_SET_BIJECTION') END;

    SELECT CASE WHEN (
        SELECT COUNT(*) FROM fin_dimension_set_entry e
        WHERE e.org_id = NEW.org_id AND e.dimension_set_id = NEW.dimension_set_id
    ) >= (
        SELECT s.dim_count FROM fin_dimension_set s
        WHERE s.org_id = NEW.org_id AND s.id = NEW.dimension_set_id
    ) THEN RAISE(ABORT, 'ERR_DIMENSION_SET_BIJECTION') END;
END;

DROP TRIGGER IF EXISTS trg_sqlite_fin_jline_hot_slots_fk;
CREATE TRIGGER trg_sqlite_fin_jline_hot_slots_fk
BEFORE INSERT ON fin_journal_line FOR EACH ROW
BEGIN
    SELECT CASE WHEN NEW.party_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM party_party p WHERE p.org_id = NEW.org_id AND p.id = NEW.party_id
    ) THEN RAISE(ABORT, 'ERR_FOREIGN_PARTY_TARGET') END;
    SELECT CASE WHEN NEW.contract_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM cat_contract c WHERE c.org_id = NEW.org_id AND c.id = NEW.contract_id
    ) THEN RAISE(ABORT, 'ERR_FOREIGN_CONTRACT_TARGET') END;
    SELECT CASE WHEN NEW.direction_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM ref_direction d WHERE d.org_id = NEW.org_id AND d.id = NEW.direction_id
    ) THEN RAISE(ABORT, 'ERR_FOREIGN_DIRECTION_TARGET') END;
    SELECT CASE WHEN NEW.article_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM ref_article a WHERE a.org_id = NEW.org_id AND a.id = NEW.article_id
    ) THEN RAISE(ABORT, 'ERR_FOREIGN_ARTICLE_TARGET') END;
    SELECT CASE WHEN NEW.dimension_set_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM fin_dimension_set ds WHERE ds.org_id = NEW.org_id AND ds.id = NEW.dimension_set_id
    ) THEN RAISE(ABORT, 'ERR_FOREIGN_DIMENSION_SET') END;
END;
