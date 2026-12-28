INSERT INTO fin_soft_post_admission(org_id,entry_id,book_code,period_id,actor_id,lock_epoch,override_reason)
SELECT g.org_id,(g.payload->'identities'->CAST(e.key AS INTEGER))->>'id',
       l.book_code,l.period_id,?3,l.lock_epoch,g.payload->>'reason'
FROM fin_posting_group g JOIN json_each(g.payload->'posting'->'entries') e
JOIN fin_period_lock l ON l.org_id=g.org_id AND l.book_code=e.value->>'bookCode'
  AND l.period_id=substr(coalesce(e.value->>'occurredOn', g.payload->'posting'->>'occurredOn'),1,7)
WHERE g.org_id=?1 AND g.id=?2 AND l.lock_status='SOFT_CLOSED';
