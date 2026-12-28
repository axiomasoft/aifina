WITH history AS (
    SELECT org_id, external_shift_ulid, source_digest, slips_jcs, refunds_jcs
    FROM resto_shift_report WHERE org_id=$1 AND tenant_id=$2
), payments AS (
    SELECT h.external_shift_ulid, s.value AS slip FROM history h, OLD_SLIPS AS s
), targets AS (
    SELECT f.value->>'originalShiftUlid' AS shift_id, f.value->>'originalReceiptUlid' AS receipt_id
    FROM NEW_REFUNDS AS f
), originals AS (
    SELECT external_shift_ulid, slip->>'receiptUlid' FROM payments
    WHERE external_shift_ulid IN (SELECT shift_id FROM targets)
    UNION ALL
    SELECT h.external_shift_ulid, i.value FROM history h
    JOIN cmd_receipt c ON c.org_id=h.org_id AND c.payload_sha256=h.source_digest
        AND c.command_type='catering.shift' AND c.status='COMPLETED', RECEIPT_IDS AS i
    WHERE h.external_shift_ulid IN (SELECT shift_id FROM targets)
)
SELECT 'duplicate electronic slip' AS reason WHERE EXISTS (
    SELECT s.value->>'terminalId', s.value->>'rrn', s.value->>'qrcId' FROM NEW_SLIPS AS s
    INTERSECT
    SELECT slip->>'terminalId', slip->>'rrn', slip->>'qrcId' FROM payments
)
UNION ALL
SELECT 'duplicate refund target' WHERE EXISTS (SELECT 1 FROM targets) AND EXISTS (
    SELECT shift_id, receipt_id FROM targets
    INTERSECT
    SELECT f.value->>'originalShiftUlid', f.value->>'originalReceiptUlid'
    FROM history h, OLD_REFUNDS AS f
)
UNION ALL
SELECT 'unknown original shift or receipt' WHERE EXISTS (SELECT 1 FROM targets) AND EXISTS (
    SELECT shift_id, receipt_id FROM targets EXCEPT SELECT * FROM originals
)
