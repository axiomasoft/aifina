use super::*;

#[tokio::test]
async fn conflicting_owners_leave_installed_catalog_and_history_intact() -> TestResult {
    let mut host = Host::deployed("conflicting_owners", Installed::Receipts, true).await?;
    let data = rows(&host.admin).await?;
    let objects = catalog(&host.admin).await?;
    let guard = DDL.lock().await;
    let err = apply_data_plane_p23_migrations(&host.admin)
        .await
        .err()
        .ok_or("conflicting ownership migrated")?;
    drop(guard);
    let aifina_store_pg::PgStoreError::Backend(message) = err else {
        return Err(err.into());
    };
    assert_eq!(
        message.split(" at line ").next().unwrap_or_default(),
        r#"error returned from database: duplicate key value violates unique constraint "uq_finbridge_group_owner""#
    );
    host.reopen().await?;
    assert_eq!(catalog(&host.admin).await?, objects);
    assert_eq!(rows(&host.admin).await?, data);
    assert_eq!(
        storage(&mut host.write().await?, &host.owner)
            .await?
            .progress(STREAM)
            .await?,
        Some(initial())
    );
    host.isolation(false).await?;
    Ok(())
}

#[tokio::test]
async fn primary_and_secondary_groups_survive_reinstall_and_enforce_lineage() -> TestResult {
    let mut host = Host::deployed("posting_owners", Installed::Receipts, false).await?;
    host.upgrade(1).await?;
    owners(&host, false).await?;
    attach_secondary(&host).await?;
    host.upgrade(2).await?;
    owners(&host, true).await?;
    host.isolation(true).await?;
    reject_claims(&host).await?;
    lineage::exercise(&host).await?;
    Ok(())
}

async fn owners(host: &Host, additional: bool) -> TestResult {
    let mut tx = host.write().await?;
    let actual: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT m.source_fact_ref,m.posting_group_id,m.id=f.id FROM finbridge_fact_posting_group m
         JOIN finbridge_inbox_fact f USING (tenant_id,org_id,source_fact_ref)
         ORDER BY m.source_fact_ref,m.id=f.id DESC",
    )
    .fetch_all(tx.conn())
    .await?;
    let mut expected = vec![(INVOICE, &host.primary.group, true)];
    if additional {
        expected.push((INVOICE, &host.secondary.group, false));
    }
    expected.push((PAYMENT, &host.peer.group, true));
    assert_eq!(
        actual
            .iter()
            .map(|(r, g, p)| (r.as_str(), g, *p))
            .collect::<Vec<_>>(),
        expected
    );
    let mut store = storage(&mut tx, &host.owner).await?;
    for (cursor, version) in [(10403, 4), (10404, 3)] {
        assert!(store.provenance(INVOICE, cursor, version).await?.is_empty());
    }
    let links = store.provenance(INVOICE, 10404, 4).await?;
    assert_eq!(links.len(), 1 + usize::from(additional));
    for p in std::iter::once(&host.primary).chain(additional.then_some(&host.secondary)) {
        assert!(links.iter().any(|r| r["posting_group_id"] == p.group
            && r["entry_id"] == p.entry
            && r["line_id"] == p.line
            && r["cursor_seq"] == "10404"
            && !r.contains_key("fx_revaluation_id")));
    }
    drop(store);
    tx.commit().await?;
    let captured: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT op_kind,row_payload_jcs::jsonb->>'source_fact_ref',row_payload_jcs::jsonb->>'posting_group_id'
         FROM sys_migration_cdc_log WHERE table_name='finbridge_fact_posting_group' ORDER BY cdc_seq")
        .fetch_all(&host.admin).await?;
    assert_eq!(captured.len(), usize::from(additional));
    if additional {
        assert_eq!(
            captured,
            [("I".into(), INVOICE.into(), host.secondary.group.to_string())]
        );
    }
    Ok(())
}

// The shared store's bind_posting_group is private. Stage the additional
// membership on the application connection using its actual scoped seal query.
// Only the public storage writer may record a line against that membership.
async fn attach_secondary(host: &Host) -> TestResult {
    let mut tx = host.write().await?;
    let p = &host.secondary;
    rejected(
        storage(&mut tx, &host.owner)
            .await?
            .record_line(INVOICE, &p.line, None, 10404, 4)
            .await,
    );
    let insert = concat!(
        "INSERT INTO finbridge_fact_posting_group (tenant_id,org_id,id,source_fact_ref,posting_group_id)
         SELECT $1,$2,$6,$3,$4 FROM (",
        include_str!("../../../aifina-store-sqlite/sql/finbridge/sealed_group_owner.sql"),
        ") eligible WHERE eligible.source_fact_ref IS NULL");
    for expected in [1, 0] {
        let written = sqlx::query(insert)
            .bind(host.owner.tenant_id.as_str())
            .bind(host.owner.org_id.as_str())
            .bind(INVOICE)
            .bind(&p.group)
            .bind(INVOICE_HASH)
            .bind(PrefixedUlid::generate("ext")?.as_str())
            .execute(tx.conn())
            .await?;
        assert_eq!(written.rows_affected(), expected);
    }
    storage(&mut tx, &host.owner)
        .await?
        .record_line(INVOICE, &p.line, None, 10404, 4)
        .await?;
    tx.commit().await?;
    owners(host, true).await
}

async fn reject_claims(host: &Host) -> TestResult {
    let before = rows(&host.admin).await?;
    for p in [&host.primary, &host.secondary] {
        let mut tx = host.write().await?;
        let write = sqlx::query("INSERT INTO finbridge_fact_posting_group VALUES($1,$2,$3,$4,$5)")
            .bind(PrefixedUlid::generate("ext")?.as_str())
            .bind(host.owner.org_id.as_str())
            .bind(host.owner.tenant_id.as_str())
            .bind(PAYMENT)
            .bind(&p.group)
            .execute(tx.conn())
            .await;
        state(write, "23505");
        tx.rollback().await?;
    }
    for (group, reason) in [
        (
            Some(&host.primary.group),
            "posting group already belongs to another fact",
        ),
        (
            Some(&host.secondary.group),
            "posting group already belongs to another fact",
        ),
        (None, "missing scoped receipt or sealed group"),
    ] {
        let mut tx = host.write().await?;
        let pending = posting(&mut tx, &host.owner, false).await?;
        let mut store = storage(&mut tx, &host.owner).await?;
        rejected(
            store
                .record_line(INVOICE, &pending.line, None, 10404, 4)
                .await,
        );
        drop(store);
        let err = refund(host, &mut tx, group.unwrap_or(&pending.group))
            .await?
            .err()
            .ok_or("receipt claimed unavailable group")?;
        assert_eq!(err.code, "aifina.finbridge.storage");
        assert_eq!(err.detail, reason);
        tx.rollback().await?;
        assert_eq!(rows(&host.admin).await?, before);
    }
    let mut tx = host.write().await?;
    let valid = posting(&mut tx, &host.owner, true).await?;
    refund(host, &mut tx, &valid.group).await??;
    storage(&mut tx, &host.owner)
        .await?
        .record_line(REFUND, &valid.line, None, 10403, 3)
        .await?;
    tx.commit().await?;
    let mut tx = host.write().await?;
    let links = storage(&mut tx, &host.owner)
        .await?
        .provenance(REFUND, 10403, 3)
        .await?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["posting_group_id"], valid.group);
    tx.commit().await?;
    Ok(())
}

async fn refund(
    host: &Host,
    tx: &mut TenantTx<'_>,
    group: &str,
) -> TestResult<Result<(), ProblemDetails>> {
    use aifina_bridges::finbridge::{AppliedReceipt, VatRule};
    let (fact, proof, body) = signed(&host.owner, 1)?;
    let stream = subscriber(tx, &host.owner, "refund").await?;
    let mut store = storage(tx, &host.owner).await?;
    store
        .record_delivery(
            &stream,
            &Delivery {
                cursor: 10403,
                reference: Some(REFUND),
                envelope: body,
                proof: &proof,
                outcome: "POSTED",
                quarantine: None,
            },
        )
        .await?;
    let receipt = AppliedReceipt {
        economic_digest: REFUND_HASH.into(),
        vat_rule: VatRule {
            pinned: rule()?,
            hint_codes: vec![],
        },
        advance_vat_hints: Default::default(),
    };
    Ok(store
        .insert_receipt(&stream, &fact, &receipt, group, 130)
        .await)
}
