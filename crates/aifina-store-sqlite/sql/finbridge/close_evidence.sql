WITH organization AS (
    SELECT id,COALESCE(tenant_account_id,'ten_' || substr(id,5)) AS tenant_id FROM core_organization WHERE id=$1
), required(stream) AS (
    SELECT substr(k.key,length('finbridge.currencies.')+1) FROM org_setting k
    JOIN organization o ON o.id=k.org_id WHERE k.key LIKE 'finbridge.currencies.%'
)
SELECT q.stream, k.value AS required, t.value AS tail, CAST(s.processed_cursor AS TEXT) AS processed,
    CASE WHEN EXISTS (SELECT 1 FROM finbridge_quarantine z WHERE z.org_id=o.id AND z.tenant_id=o.tenant_id
        AND z.stream_id=q.stream AND z.resolved_version IS NULL) THEN '1' ELSE '0' END AS opened,
    CASE WHEN EXISTS (SELECT 1 FROM sync_inbox i WHERE i.org_id=o.id AND i.id=q.stream
        AND i.item_type='finbridge.signed_collection' AND i.status<>'inactive') THEN '1' ELSE '0' END AS retained,
    CASE WHEN stamp.value='true' THEN r.currency END AS currency, CASE WHEN r.is_zero_delta_verified THEN '1' ELSE '0' END AS verified
FROM required q CROSS JOIN organization o
LEFT JOIN finbridge_stream s ON s.org_id=o.id AND s.tenant_id=o.tenant_id AND s.id=q.stream
LEFT JOIN org_setting k ON k.org_id=o.id AND k.key='finbridge.currencies.' || q.stream
LEFT JOIN org_setting t ON t.org_id=o.id AND t.key='finbridge.tail.' || q.stream
LEFT JOIN finbridge_acc62_recon r ON r.org_id=o.id AND r.tenant_id=o.tenant_id AND r.stream_id=s.id
    AND r.cursor_seq=s.processed_cursor AND r.effect_version=s.effect_version
LEFT JOIN org_setting stamp ON stamp.org_id=o.id AND stamp.key='finbridge.checkpoint.' || r.id
ORDER BY q.stream,r.currency
