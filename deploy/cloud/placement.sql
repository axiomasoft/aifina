-- Install after the control-plane migrations. Serialize against envelope application on the parent.
CREATE OR REPLACE FUNCTION aifina_cp.redeliver_snapshot() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    PERFORM 1 FROM aifina_cp.cp_tenant_account WHERE id=NEW.tenant_account_id FOR UPDATE;
    INSERT INTO aifina_cp.cp_entitlement_outbox
        (tenant_account_id,scope_key,envelope_seq,payload_sha256,envelope_jcs,plane_a_state,target_pod_id)
    SELECT e.tenant_account_id,s.scope_key,e.last_accepted_envelope_seq,e.payload_sha256,
           e.envelope_jcs,e.plane_a_state,NEW.pod_id
    FROM aifina_cp.cp_account_entitlement e
    JOIN aifina_cp.cp_entitlement_instance_seq s USING (tenant_account_id,payload_sha256)
    WHERE e.tenant_account_id=NEW.tenant_account_id AND s.instance_envelope_seq=e.last_accepted_envelope_seq
      AND (s.instance_id IS NULL OR s.instance_id=NEW.pod_id)
      AND e.plane_a_state IN ('VALID','EXPIRING_WARN')
    ON CONFLICT (scope_key,envelope_seq,payload_sha256,target_pod_id)
    DO UPDATE SET status='PENDING',delivered_at=NULL,commit_xid=pg_current_xact_id();
    RETURN NEW;
END $$;
ALTER FUNCTION aifina_cp.redeliver_snapshot() OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.redeliver_snapshot() FROM PUBLIC;
CREATE OR REPLACE TRIGGER dedicated_snapshot AFTER INSERT OR UPDATE OF pod_id ON aifina_cp.cp_tenant_placement
    FOR EACH ROW EXECUTE FUNCTION aifina_cp.redeliver_snapshot();

CREATE OR REPLACE FUNCTION aifina_cp.commit_dedicated_placement(tenant text, org text, inst text, db text)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE lineage text := gen_random_uuid()::text;
BEGIN
    -- Host inventory and account are provisioned by the portal, never supplied as raw DSNs.
    PERFORM 1 FROM aifina_cp.cp_pod_catalog WHERE pod_id=inst AND tier_kind='DEDICATED_DB'
        AND status='ONLINE_ACCEPTING' FOR UPDATE;
    IF NOT FOUND OR db<>lower(inst) OR EXISTS (
        SELECT FROM aifina_cp.cp_tenant_placement WHERE pod_id=inst AND org_id<>org
    ) THEN RAISE EXCEPTION 'Invalid dedicated host' USING ERRCODE='55000'; END IF;
    INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name)
        VALUES(org,tenant,inst,db) ON CONFLICT (org_id) DO NOTHING;
    IF NOT EXISTS (SELECT FROM aifina_cp.cp_tenant_placement WHERE org_id=org AND tenant_account_id=tenant
            AND pod_id=inst AND db_name=db AND placement_epoch=1 AND freeze_state='ACTIVE') THEN
        RAISE EXCEPTION 'Placement conflict' USING ERRCODE='40001';
    END IF;
    IF NOT EXISTS (SELECT FROM aifina_cp.org_placement WHERE org_id=org AND instance_id=inst
            AND tenant_account_id=tenant AND pod_id=inst AND db_name=db AND placement_epoch=1 AND freeze_state='ACTIVE') THEN
        PERFORM aifina_cp.cp_cas_org_placement(org,tenant,inst,inst,db,0,'ACTIVE');
    END IF;
    PERFORM aifina_cp.cp_register_authority_ledger(org,inst,1,lineage,lineage,'0');
END $$;
ALTER FUNCTION aifina_cp.commit_dedicated_placement(text,text,text,text) OWNER TO aifina_cp_owner;
REVOKE ALL ON FUNCTION aifina_cp.commit_dedicated_placement(text,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION aifina_cp.commit_dedicated_placement(text,text,text,text) TO aifina_cp_runtime;
