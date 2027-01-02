//! Forward installation for pods with the online migration coordinator.
//! A standalone SDK database has no epoch or CDC log.

use super::tenant_tables;
use std::fmt::Write;

/// Add only the migrator's organization-scoped replay rights and capture triggers.
/// The original app and relay policies remain in force.
pub fn postgres_online_sql() -> String {
    let mut ddl = String::new();
    for table in tenant_tables() {
        let name = table.name;
        if table.has_sequence() {
            // Different pods allocate the same row numbers. Keep the original value
            // (including info register known_at) but qualify it by organization.
            let _ = writeln!(
                ddl,
                "
ALTER TABLE public.{name} OWNER TO aifina_owner;
DO $$ BEGIN
    IF EXISTS (SELECT FROM pg_constraint WHERE conrelid='public.{name}'::regclass
                AND contype='p' AND cardinality(conkey)=1) THEN
        ALTER TABLE public.{name} DROP CONSTRAINT {name}_pkey, ADD PRIMARY KEY (org_id,seq);
    END IF;
END $$;"
            );
        }
        let keys = table.primary_key.join("','");
        let _ = writeln!(
            ddl,
            "
GRANT SELECT, INSERT, UPDATE, DELETE ON public.{name} TO aifina_migrator;
DROP POLICY IF EXISTS {name}_migrator_tenant ON public.{name};
CREATE POLICY {name}_migrator_tenant ON public.{name} AS RESTRICTIVE FOR ALL TO aifina_migrator
    USING (org_id = NULLIF(current_setting('axioma.org_id',true),''))
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id',true),''));
DROP POLICY IF EXISTS {name}_migrator_scope ON public.{name};
CREATE POLICY {name}_migrator_scope ON public.{name} AS PERMISSIVE FOR ALL TO aifina_migrator
    USING (NULLIF(current_setting('axioma.org_id',true),'') IS NOT NULL)
    WITH CHECK (org_id = NULLIF(current_setting('axioma.org_id',true),''));
DROP TRIGGER IF EXISTS trg_{name}_write_admission ON public.{name};
DROP TRIGGER IF EXISTS trg_{name}_cdc_capture ON public.{name};
CREATE TRIGGER trg_{name}_cdc_capture AFTER INSERT OR UPDATE OR DELETE ON public.{name}
    FOR EACH ROW EXECUTE FUNCTION axioma.capture_sdk_change('{keys}');"
        );
    }
    ddl.push_str(
        "DROP POLICY IF EXISTS sdk_outbox_relay_admission ON public.sdk_outbox;
CREATE POLICY sdk_outbox_relay_admission ON public.sdk_outbox AS RESTRICTIVE
    FOR ALL TO aifina_sdk_outbox_relay USING (axioma.sdk_relay_admitted(org_id))
    WITH CHECK (axioma.sdk_relay_admitted(org_id));",
    );
    ddl
}
