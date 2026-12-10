SELECT s.provider_slip_id,s.batch_id,b.settlement_date,s.network_id,s.rrn,s.authorization_code,
 s.terminal_id,s.shift_ref,CAST(s.gross_minor AS TEXT) AS gross,CAST(s.fee_gross_minor AS TEXT) AS fee,
 CASE WHEN s.is_sbp THEN 'SBP' ELSE 'CARD' END AS rail
FROM bnk_acquiring_batch b JOIN bnk_acquiring_slip s ON s.batch_id=b.id AND s.org_id=b.org_id
JOIN core_organization g ON g.id=b.org_id AND g.tenant_account_id=$2
WHERE b.org_id=$1 AND b.account_id=$3 AND b.settlement_date BETWEEN $4 AND $5 AND b.currency_code=$6
