SELECT CAST(s.period_until AS TEXT) AS due, CAST(s.principal_minor AS TEXT) AS principal, c.currency_code
FROM fa_lease_contract c JOIN fa_lease_schedule s
  ON s.org_id=c.org_id AND s.lease_contract_id=c.lease_contract_id AND s.revision_seq=c.revision_seq
WHERE c.org_id=$1 AND c.effective_on<=$2 AND s.period_until>$2
AND NOT EXISTS (SELECT 1 FROM fa_lease_contract newer WHERE newer.org_id=c.org_id
    AND newer.lease_contract_id=c.lease_contract_id AND newer.effective_on<=$2 AND newer.revision_seq>c.revision_seq)
ORDER BY c.lease_contract_id,s.period_no
