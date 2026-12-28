CREATE TRIGGER IF NOT EXISTS posted_header_update BEFORE UPDATE ON doc_header WHEN OLD.status <> 'DRAFT' AND NOT (OLD.status='POSTED' AND NEW.status='REVERSED' AND NEW.id IS OLD.id AND NEW.org_id IS OLD.org_id AND NEW.created_at IS OLD.created_at AND NEW.doc_type IS OLD.doc_type AND NEW.number IS OLD.number AND NEW.doc_date IS OLD.doc_date AND NEW.economic_date IS OLD.economic_date AND NEW.party_id IS OLD.party_id AND NEW.contract_id IS OLD.contract_id AND NEW.direction_id IS OLD.direction_id AND NEW.currency IS OLD.currency AND NEW.total_minor IS OLD.total_minor AND NEW.total_tax_minor IS OLD.total_tax_minor AND NEW.tax_calculation_id IS OLD.tax_calculation_id AND NEW.origin IS OLD.origin AND NEW.ext IS OLD.ext AND NEW.posted_at IS OLD.posted_at AND NEW.posted_by IS OLD.posted_by AND NEW.draft_revision IS OLD.draft_revision AND NEW.corrects_doc_id IS OLD.corrects_doc_id AND EXISTS(SELECT 1 FROM doc_header correction WHERE correction.org_id=OLD.org_id AND correction.corrects_doc_id=OLD.id AND correction.status='POSTED'))
BEGIN SELECT RAISE(ABORT,'ERR_IMMUTABLE_POSTED_DOC'); END;
CREATE TRIGGER IF NOT EXISTS posted_header_delete BEFORE DELETE ON doc_header WHEN OLD.status <> 'DRAFT'
BEGIN SELECT RAISE(ABORT,'ERR_IMMUTABLE_POSTED_DOC'); END;
CREATE TRIGGER IF NOT EXISTS guard_line_insert BEFORE INSERT ON doc_line WHEN
NOT EXISTS(SELECT 1 FROM doc_header WHERE org_id=NEW.org_id AND id=NEW.document_id AND status='DRAFT')
BEGIN SELECT RAISE(ABORT,'ERR_IMMUTABLE_POSTED_DOC'); END;
CREATE TRIGGER IF NOT EXISTS guard_line_update BEFORE UPDATE ON doc_line WHEN
NOT EXISTS(SELECT 1 FROM doc_header WHERE org_id=OLD.org_id AND id=OLD.document_id AND status='DRAFT') OR NOT EXISTS(SELECT 1 FROM doc_header WHERE org_id=NEW.org_id AND id=NEW.document_id AND status='DRAFT')
BEGIN SELECT RAISE(ABORT,'ERR_IMMUTABLE_POSTED_DOC'); END;
CREATE TRIGGER IF NOT EXISTS guard_line_delete BEFORE DELETE ON doc_line WHEN
NOT EXISTS(SELECT 1 FROM doc_header WHERE org_id=OLD.org_id AND id=OLD.document_id AND status='DRAFT')
BEGIN SELECT RAISE(ABORT,'ERR_IMMUTABLE_POSTED_DOC'); END;
