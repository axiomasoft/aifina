//! Local onboarding preferences and an organization-wide cutover interlock.
const TABLE: &str = "
CREATE TABLE IF NOT EXISTS sys_onboarding_state (
 onboarding_id TEXT PRIMARY KEY CHECK(length(onboarding_id)=30 AND substr(onboarding_id,1,4)='onb_'),
 tenant_id TEXT NOT NULL, org_id TEXT NOT NULL REFERENCES core_organization(id), actor_id TEXT NOT NULL,
 persona_id TEXT NOT NULL CHECK(persona_id IN ('owner','cfo','chief_accountant','primary_accountant',
 'bank_treasury_operator','hr_payroll','warehouse_marketplace','external_auditor','org_admin','instance_admin')),
 branch TEXT NOT NULL CHECK(branch IN ('company','migration','team','demo')),
 tax_confirmed_at BIGINT, tax_confirmed_by TEXT,
 egrul_enrichment_pending INTEGER NOT NULL DEFAULT 0 CHECK(egrul_enrichment_pending IN (0,1)),
 demo_dirty_ops_cnt INTEGER NOT NULL DEFAULT 0 CHECK(demo_dirty_ops_cnt>=0), demo_archived_at BIGINT,
 checklist_state TEXT NOT NULL DEFAULT 'collapsed' CHECK(checklist_state IN ('expanded','collapsed','dismissed')),
 sync_class TEXT NOT NULL DEFAULT 'LOCAL_ONLY' CHECK(sync_class='LOCAL_ONLY'),
 CHECK((tax_confirmed_at IS NULL)=(tax_confirmed_by IS NULL)),
 CHECK(branch<>'company' OR (tax_confirmed_at IS NOT NULL AND tax_confirmed_by=actor_id)),
 UNIQUE(tenant_id,org_id,actor_id)
)";
const BLOCK: &str = "NEW.lock_status <> 'OPEN' AND EXISTS (SELECT 1 FROM imp_migration_run m WHERE m.org_id=NEW.org_id AND m.status='BLOCKED')";
/// Install after the migration and ledger tables, inside the host upgrade transaction.
pub fn ddl(pg: bool) -> String {
    if pg {
        return format!("{TABLE};
ALTER TABLE sys_onboarding_state ENABLE ROW LEVEL SECURITY;
ALTER TABLE sys_onboarding_state FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS onboarding_org ON sys_onboarding_state;
DROP POLICY IF EXISTS onboarding_tenant ON sys_onboarding_state;
CREATE POLICY onboarding_org ON sys_onboarding_state FOR ALL TO axioma_app
 USING(org_id=current_setting('axioma.org_id',true) AND actor_id=current_setting('axioma.actor_id',true))
 WITH CHECK(org_id=current_setting('axioma.org_id',true) AND actor_id=current_setting('axioma.actor_id',true));
CREATE POLICY onboarding_tenant ON sys_onboarding_state AS RESTRICTIVE FOR ALL TO axioma_app
 USING(tenant_id=current_setting('axioma.tenant_id',true)) WITH CHECK(tenant_id=current_setting('axioma.tenant_id',true));
GRANT SELECT,INSERT,UPDATE ON sys_onboarding_state TO axioma_app;
CREATE OR REPLACE FUNCTION axioma.block_unreconciled_close() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN IF {BLOCK} THEN RAISE EXCEPTION 'MIG_GATE1_BLOCKED' USING ERRCODE='23514'; END IF; RETURN NEW; END $$;
CREATE OR REPLACE TRIGGER migration_close BEFORE INSERT OR UPDATE OF lock_status ON fin_period_lock
 FOR EACH ROW EXECUTE FUNCTION axioma.block_unreconciled_close();\n");
    }
    let mut sql = format!("{} STRICT;\n", TABLE.replace("BIGINT", "INTEGER"));
    for (suffix, event) in [("insert", "INSERT"), ("update", "UPDATE OF lock_status")] {
        sql.push_str(&format!("CREATE TRIGGER IF NOT EXISTS migration_close_{suffix} BEFORE {event} ON fin_period_lock
 WHEN {BLOCK} BEGIN SELECT RAISE(ABORT,'MIG_GATE1_BLOCKED'); END;\n"));
    }
    sql
}
