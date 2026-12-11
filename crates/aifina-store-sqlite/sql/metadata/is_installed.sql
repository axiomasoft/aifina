SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='doc_document' AND type='view') AND EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='guard_line_update');
