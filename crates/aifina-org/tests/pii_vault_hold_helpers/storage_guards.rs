use super::*;

pub(crate) struct PgGuardCheckCtx<'a> {
    pub(crate) ten_id: &'a str,
    pub(crate) org_a: &'a str,
    pub(crate) org_b: &'a str,
    pub(crate) actor_a: &'a str,
    pub(crate) subject_id: &'a str,
    pub(crate) opt_key_id: &'a str,
}

pub(crate) async fn verify_pg19_worm_view_and_slot_guards(
    su: &PgPool,
    rt: &PgPool,
    ctx: PgGuardCheckCtx<'_>,
) -> Result<(), String> {
    let PgGuardCheckCtx {
        ten_id,
        org_a,
        org_b,
        actor_a,
        subject_id,
        opt_key_id,
    } = ctx;
    use aifina_store_pg::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
    use sqlx::Row;

    // 1. PG19 security_invoker view `pii_destruction_act`: org_a sees >=1 row, org_b sees 0 rows via `aifina_runtime`!
    let count_a: i64 = {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::read(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let row = sqlx::query("SELECT COUNT(*)::BIGINT AS cnt FROM public.pii_destruction_act")
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
        let c: i64 = row.try_get("cnt").map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        c
    };
    assert!(
        count_a >= 1,
        "org_a must see its own act via security_invoker view"
    );

    let count_b: i64 = {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::read(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_b.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let row = sqlx::query("SELECT COUNT(*)::BIGINT AS cnt FROM public.pii_destruction_act")
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
        let c: i64 = row.try_get("cnt").map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        c
    };
    assert_eq!(
        count_b, 0,
        "org_b MUST see 0 rows via security_invoker view"
    );

    // 2. Slot-to-payload composite FK blocks binding CORE_PII cipher to OPT_OPERATIONAL_DEK key_id!
    {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let bad_slot = sqlx::query(
            "UPDATE public.pii_vault_cipher SET key_id = $1
             WHERE org_id = $2 AND subject_id = $3 AND cipher_slot = 'CORE_PII'",
        )
        .bind(opt_key_id)
        .bind(org_a)
        .bind(subject_id)
        .execute(tx.conn())
        .await;
        assert!(
            bad_slot.is_err(),
            "PG19 composite FK must reject slot-to-payload mismatch"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // 3. PG19 WORM triggers reject UPDATE, DELETE, and TRUNCATE on `pii_vault_destruction_act`!
    {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let upd = sqlx::query(
            "UPDATE public.pii_vault_destruction_act SET act_number = 'TAMPERED' WHERE org_id = $1",
        )
        .bind(org_a)
        .execute(tx.conn())
        .await;
        assert!(upd.is_err(), "PG19 WORM must reject act UPDATE");
        tx.rollback().await.map_err(|e| e.to_string())?;
    }
    {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let del = sqlx::query("DELETE FROM public.pii_vault_destruction_act WHERE org_id = $1")
            .bind(org_a)
            .execute(tx.conn())
            .await;
        assert!(del.is_err(), "PG19 WORM must reject act DELETE");
        tx.rollback().await.map_err(|e| e.to_string())?;
    }
    let trunc = sqlx::query("TRUNCATE TABLE public.pii_vault_destruction_act")
        .execute(su)
        .await;
    assert!(
        trunc.is_err(),
        "PG19 WORM trigger must reject TRUNCATE even as superuser"
    );

    Ok(())
}
