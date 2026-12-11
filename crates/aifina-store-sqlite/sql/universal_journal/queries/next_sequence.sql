INSERT INTO fin_journal_sequence(org_id,committed_seq) VALUES(?1,1) ON CONFLICT(org_id) DO UPDATE SET committed_seq=fin_journal_sequence.committed_seq+1 RETURNING committed_seq;
