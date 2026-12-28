-- Install after the instruction table. The scope inherits direction and article
-- policies. Limits are inserted before their immutable scope in the same TX.
DROP POLICY IF EXISTS treasury_article ON public.trs_budget_scope;
CREATE POLICY treasury_article ON public.trs_budget_scope AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.ref_article a
        WHERE a.org_id = trs_budget_scope.org_id AND a.id = trs_budget_scope.article_id));

DROP POLICY IF EXISTS treasury_read ON public.trs_bdds_limit;
CREATE POLICY treasury_read ON public.trs_bdds_limit AS RESTRICTIVE FOR SELECT TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_bdds_limit.org_id AND s.id = trs_bdds_limit.id));
DROP POLICY IF EXISTS treasury_write ON public.trs_bdds_limit;
CREATE POLICY treasury_write ON public.trs_bdds_limit AS RESTRICTIVE FOR UPDATE TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_bdds_limit.org_id AND s.id = trs_bdds_limit.id));

DROP POLICY IF EXISTS treasury_scope ON public.trs_payment_request;
CREATE POLICY treasury_scope ON public.trs_payment_request AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_budget_scope s
        WHERE s.org_id = trs_payment_request.org_id AND s.id = trs_payment_request.limit_id));
DROP POLICY IF EXISTS treasury_request ON public.trs_payment_instruction;
CREATE POLICY treasury_request ON public.trs_payment_instruction AS RESTRICTIVE FOR ALL TO axioma_app
    USING (EXISTS (SELECT 1 FROM public.trs_payment_request p
        WHERE p.org_id = trs_payment_instruction.org_id AND p.id = trs_payment_instruction.id));
