LOCK TABLE public.doc_document, public.doc_line IN ACCESS EXCLUSIVE MODE;
ALTER TABLE public.doc_document NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.doc_line NO FORCE ROW LEVEL SECURITY;
