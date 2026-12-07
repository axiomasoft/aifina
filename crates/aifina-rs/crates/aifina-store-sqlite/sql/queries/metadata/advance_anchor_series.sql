INSERT INTO sys_doc_sequence(series_key,last_number) VALUES(?1,?2) ON CONFLICT(series_key) DO UPDATE SET last_number=excluded.last_number WHERE sys_doc_sequence.last_number < excluded.last_number;
