SELECT (
    EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'trg_sqlite_fin_account_version_bind_identity')
    AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_coa_profile')
    AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_dimension_set')
    AND EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_dimension_set_entry')
    AND (
        SELECT COUNT(DISTINCT "table") FROM pragma_foreign_key_list('fin_journal_line')
        WHERE "table" IN ('party_party', 'cat_contract', 'ref_direction', 'ref_article', 'fin_dimension_set')
          AND on_delete = 'RESTRICT'
    ) = 5
);
