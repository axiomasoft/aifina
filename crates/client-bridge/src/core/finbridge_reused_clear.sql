SELECT json_object(
  'filingUnitId',t.filing_unit_id,'sourceDocId',ship.id,'buyerPartyId',i.party_id,'contractId',i.contract_id,
  'shipmentSfNo','DUPLICATE-SHIP','salesKvo','01','advanceDeductionKvo','22','allocationKey','already-posted',
  'clearedAdvances',json_array(json_object('advanceInvoiceId',a.vat_invoice_id,'settlementBatchId',b.id,
    'clearVat',json_object('minor','0','currency',i.currency))))
FROM fin_settlement_batch b JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id AND l.leg_role='CREDIT_SETTLEMENT'
JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id AND i.orig_amount_minor=1
JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id
JOIN doc_header ship ON ship.org_id=j.org_id AND ship.id=j.document_id AND ship.number='SHIP-1'
JOIN tax_event t ON t.org_id=ship.org_id AND t.source_doc_id=ship.id
WHERE b.org_id=?1 AND b.batch_kind='CLEARING'
