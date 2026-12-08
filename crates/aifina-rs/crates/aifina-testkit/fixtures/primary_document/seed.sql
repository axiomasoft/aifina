INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
VALUES ('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
VALUES ('{org}','dir_00000000000000000000000006',0,'Main','main',TRUE,'/');
INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
VALUES ('{org}','REGISTER','2026-04','OPEN',1,'fixture',0);
INSERT INTO inv_availability_slot VALUES ('{org}','STOCK_SKU','whs_00000000000000000000000007','sku_00000000000000000000000008',0,0);
INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,direction_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
VALUES ('{org}','doc_00000000000000000000000005',0,'ADVANCE','DRAFT','2026-02-13',0,'dir_00000000000000000000000006','RUB',0,0,'NATIVE','{}',0);
