SELECT (
    EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'trg_sqlite_fin_account_version_bind_identity')
    AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_coa_profile')
    AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_dimension_set')
    AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_dimension_set_entry')
);
