SELECT NOT EXISTS(SELECT 1 FROM pragma_table_info('cat_contract') WHERE name='contract_kind');
