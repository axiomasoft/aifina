-- CoA identity-code binding, 000.OB exclusivity, dimension-set bijection and journal hot slots.
-- The generated bitemporal table DDL protects every account-version column during supersede.

CREATE TRIGGER IF NOT EXISTS trg_sqlite_fin_account_version_bind_identity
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

CREATE TRIGGER IF NOT EXISTS trg_sqlite_fin_account_restrict_del
BEFORE DELETE ON fin_account FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM fin_account_version av
    WHERE av.org_id = OLD.org_id AND av.account_id = OLD.id
)
BEGIN
    SELECT RAISE(ABORT, 'ERR_ACCOUNT_HAS_VERSIONS');
END;

CREATE TRIGGER IF NOT EXISTS trg_sqlite_fin_dim_entry_bijection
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

CREATE TRIGGER IF NOT EXISTS trg_sqlite_fin_jline_hot_slots_fk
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
