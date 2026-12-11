SELECT json_object(
    'rejected', (SELECT count(*) FROM agt_events e JOIN agt_confirmation_tokens t
                 ON e.org_id=t.org_id AND e.confirmation_id=t.id WHERE e.org_id=?1
                 AND t.status='rejected' AND e.metadata->>'event'='ACTION_REJECTED'),
    'editedDebits', (SELECT count(*) FROM fin_journal_line l JOIN fin_account_version a
                     ON l.org_id=a.org_id AND l.account_version_id=a.id WHERE l.org_id=?1
                     AND l.side='debit' AND a.code='44.01' AND l.amount_minor=43 AND l.currency='USD'),
    'superseded', (SELECT count(*) FROM agt_confirmation_tokens WHERE org_id=?1 AND status='superseded'),
    'committed', (SELECT count(*) FROM agt_confirmation_tokens WHERE org_id=?1 AND status='committed'),
    'events', (SELECT count(*) FROM agt_events e JOIN cmd_receipt c
              ON c.org_id=e.org_id AND c.id=e.metadata->>'cmdReceiptId'
              WHERE e.org_id=?1 AND e.hitl_decision='edit_and_commit' AND c.status='COMPLETED'),
    'lines', (SELECT count(*) FROM fin_journal_line WHERE org_id=?1 AND amount_minor=43 AND currency='USD'),
    'usedMinor', (SELECT CAST(used_minor AS TEXT) FROM agt_autonomy_grants WHERE org_id=?1),
    'receipts', (SELECT count(*) FROM cmd_receipt WHERE org_id=?1 AND status='COMPLETED' AND result_json->>'$.toolResult.revision'=2),
    'outbox', json(CASE WHEN EXISTS (SELECT 1 FROM sync_outbox WHERE org_id=?1 AND item_type='doc.primary.post') THEN 'true' ELSE 'false' END)
)
