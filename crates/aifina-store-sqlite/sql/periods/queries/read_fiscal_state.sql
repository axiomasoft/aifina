SELECT value_minor,as_of,raw_decimal FROM tax_payer_state
WHERE org_id=?1 AND metric_key=?2 AND period_year=?3
ORDER BY rebuilt_at DESC,id DESC LIMIT 1
