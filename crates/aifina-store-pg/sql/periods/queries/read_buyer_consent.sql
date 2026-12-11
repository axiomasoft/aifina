SELECT id,consent_date FROM fin_vat_buyer_consent
WHERE org_id=$1 AND original_document_id=$2 AND adjustment_document_id=$3
