SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ext_identity_link') AND NOT EXISTS(SELECT 1 FROM pragma_table_info('ext_identity_link') WHERE name='valid_from');
