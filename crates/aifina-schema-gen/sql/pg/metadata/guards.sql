CREATE OR REPLACE FUNCTION axioma.guard_posted_header() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' AND OLD.status='POSTED' AND NEW.status='REVERSED' AND (to_jsonb(OLD)-'status')=(to_jsonb(NEW)-'status') AND EXISTS(SELECT 1 FROM doc_header correction WHERE correction.org_id=OLD.org_id AND correction.corrects_doc_id=OLD.id AND correction.status='POSTED') THEN RETURN NEW; END IF;
    IF OLD.status <> 'DRAFT' THEN RAISE EXCEPTION 'ERR_IMMUTABLE_POSTED_DOC' USING ERRCODE='55000'; END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER guard_posted_header BEFORE UPDATE OR DELETE ON doc_header FOR EACH ROW EXECUTE FUNCTION axioma.guard_posted_header();
ALTER FUNCTION axioma.guard_posted_header() OWNER TO aifina_owner;
CREATE OR REPLACE FUNCTION axioma.guard_document_line() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP <> 'INSERT' THEN
        PERFORM 1 FROM doc_header WHERE org_id=OLD.org_id AND id=OLD.document_id AND status='DRAFT' FOR UPDATE;
        IF NOT FOUND THEN RAISE EXCEPTION 'ERR_IMMUTABLE_POSTED_DOC' USING ERRCODE='55000'; END IF;
    END IF;
    IF TG_OP <> 'DELETE' THEN
        PERFORM 1 FROM doc_header WHERE org_id=NEW.org_id AND id=NEW.document_id AND status='DRAFT' FOR UPDATE;
        IF NOT FOUND THEN RAISE EXCEPTION 'ERR_IMMUTABLE_POSTED_DOC' USING ERRCODE='55000'; END IF;
        RETURN NEW;
    END IF;
    RETURN OLD;
END $$;
CREATE OR REPLACE TRIGGER guard_document_line BEFORE INSERT OR UPDATE OR DELETE ON doc_line FOR EACH ROW EXECUTE FUNCTION axioma.guard_document_line();
ALTER FUNCTION axioma.guard_document_line() OWNER TO aifina_owner;
ALTER TABLE doc_header ALTER COLUMN draft_revision SET DEFAULT 0;

DROP POLICY IF EXISTS doc_line_header_scope ON doc_line;
CREATE POLICY doc_line_header_scope ON doc_line AS RESTRICTIVE FOR ALL TO axioma_app
USING (EXISTS(SELECT 1 FROM doc_header d WHERE d.org_id=doc_line.org_id AND d.id=doc_line.document_id))
WITH CHECK (EXISTS(SELECT 1 FROM doc_header d WHERE d.org_id=doc_line.org_id AND d.id=doc_line.document_id));
