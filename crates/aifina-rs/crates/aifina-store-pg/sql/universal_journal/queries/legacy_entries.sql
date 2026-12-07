SELECT CAST(jsonb_build_object('id',h.id,'book',h.book_code,'date',h.occurred_on,'currency',h.functional_currency,
 'document',h.document_id,'reversed',h.reversal_of_id,'red',CASE WHEN h.is_red_storno THEN 1 ELSE 0 END,'lines',(
 SELECT jsonb_agg(jsonb_build_object('id',l.id,'number',l.line_no,'original_number',o.line_no,'class',v.account_class,'profit',CASE WHEN v.is_pre_tax_profit THEN 1 ELSE 0 END,
         'line',jsonb_build_object('leg',jsonb_build_object('accountVersionId',l.account_version_id,'side',l.side,
           'amount',jsonb_build_object('minor',CAST(l.amount_minor AS text),'currency',l.currency),'baseAmount',jsonb_build_object('minor',CAST(l.base_amount_minor AS text),'currency',h.functional_currency),
           'hotSlots',jsonb_build_object('partyId',l.party_id,'contractId',l.contract_id,'articleId',l.article_id,'directionId',l.direction_id,'openItemId',l.open_item_id),
           'extraDims',coalesce(ds.dims_jcs::jsonb,'{}'::jsonb)),'qtyMicro',CAST(l.qty_micro AS text),'nuAmount',jsonb_build_object('minor',CAST(l.nu_amount_minor AS text),'currency',h.functional_currency),
           'dimensionSetId',l.dimension_set_id,'pbu18Origin',l.pbu18_origin,'taxDiffCode',l.tax_diff_code,'taxCalculationId',l.tax_calculation_id)) ORDER BY l.line_no)
 FROM fin_journal_line l LEFT JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
 LEFT JOIN fin_dimension_set ds ON ds.org_id=l.org_id AND ds.id=l.dimension_set_id
 LEFT JOIN fin_journal_line o ON o.org_id=l.org_id AND o.id=l.storno_of_line_id AND o.entry_id=h.reversal_of_id
 WHERE l.org_id=h.org_id AND l.entry_id=h.id)) AS text)
FROM fin_posting_group g JOIN fin_journal_entry h ON h.org_id=g.org_id
 AND (h.id=g.entry_id OR h.id IN (SELECT jsonb_array_elements_text(g.payload::jsonb->'entryIds')))
JOIN fin_entry_seal s ON s.org_id=h.org_id AND s.entry_id=h.id
WHERE g.org_id=$1 AND g.id=$2 AND h.posting_group_id IS NULL ORDER BY (h.id=g.entry_id) DESC,h.id;
