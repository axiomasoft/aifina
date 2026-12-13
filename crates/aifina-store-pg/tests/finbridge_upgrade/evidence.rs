use super::*;
use std::collections::BTreeMap;

// Composite text preserves the exact stored JCS, NULLs and column order even
// across a column rename. Sort the complete records to cover every primary key.
pub(super) async fn rows(pool: &PgPool) -> TestResult<BTreeMap<String, Vec<String>>> {
    let mut snapshot = BTreeMap::new();
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname='public' AND
         (starts_with(tablename,'finbridge_') OR tablename IN ('fin_posting_group','fin_journal_entry',
         'fin_journal_line','fin_entry_seal','fin_journal_corr_pair','fin_journal_sequence',
         'fin_fx_revaluation','fin_open_item','sys_migration_cdc_log'))")
        .fetch_all(pool).await?;
    for table in tables {
        assert!(
            table
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );
        let sql = format!("SELECT t::text FROM public.{table} t ORDER BY 1");
        snapshot.insert(
            table,
            sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_all(pool)
                .await?,
        );
    }
    Ok(snapshot)
}

pub(super) async fn catalog(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "WITH tables AS (SELECT * FROM pg_class WHERE relnamespace='public'::regnamespace
            AND relkind='r' AND starts_with(relname,'finbridge_'))
         SELECT concat('grant:',relname,':',relacl,':',relrowsecurity,':',relforcerowsecurity) FROM tables
         UNION ALL SELECT concat('fk:',relname,':',pg_get_constraintdef(c.oid),':',convalidated)
            FROM pg_constraint c JOIN tables t ON t.oid=c.conrelid WHERE contype='f'
         UNION ALL SELECT concat('index:',pg_get_indexdef(indexrelid),':',indisvalid)
            FROM pg_index JOIN tables ON oid=indrelid
         UNION ALL SELECT concat('policy:',p::text) FROM pg_policies p
            WHERE schemaname='public' AND tablename IN (SELECT relname FROM tables)
         UNION ALL SELECT concat('trigger:',pg_get_triggerdef(g.oid),':',tgenabled)
            FROM pg_trigger g JOIN tables t ON t.oid=tgrelid WHERE NOT tgisinternal
         UNION ALL SELECT concat('column:',relname,':',attnum,':',attname,':',atttypid::regtype,':',attnotnull)
            FROM pg_attribute a JOIN tables t ON t.oid=attrelid WHERE attnum>0 AND NOT attisdropped
         ORDER BY 1").fetch_all(pool).await?)
}

pub(super) async fn fresh() -> TestResult<&'static Vec<String>> {
    static CATALOG: tokio::sync::OnceCell<Vec<String>> = tokio::sync::OnceCell::const_new();
    CATALOG
        .get_or_try_init(|| async {
            let pg = database("fresh_catalog").await?;
            let pool = pg.superuser(pg.src_db).await?;
            let _guard = DDL.lock().await;
            apply_dp_ddl(&pool).await?;
            let expected = catalog(&pool).await?;
            pool.close().await;
            Ok(expected)
        })
        .await
}

pub(super) fn initial() -> StreamProgress {
    StreamProgress {
        processed: 10406,
        pending: 10406,
        confirmed: 10404,
        version: 6,
        ack_receipt: Some("[42]".into()),
    }
}

impl Host {
    pub(super) async fn history(&self, expected: StreamProgress) -> TestResult {
        let mut tx = self.write().await?;
        let payloads: Vec<(i64, String)> = sqlx::query_as(
            "SELECT cursor_seq,encode(sha256(convert_to(payload_jcs,'UTF8')),'hex')
             FROM finbridge_inbox_fact ORDER BY cursor_seq",
        )
        .fetch_all(tx.conn())
        .await?;
        assert_eq!(payloads.len(), 2);
        let mut store = storage(&mut tx, &self.owner).await?;
        // Independent byte digests of the two released canonical fixture records.
        for (reference, digest, cursor, body_sha, proof_sha) in [
            (
                PAYMENT,
                PAYMENT_HASH,
                10401,
                "7f8986cc2cdf29b13efac2dd781c9c50d512faf87173ab0bec4e3d43741b1230",
                "91aba8989eb0ae98211269e1687f8ce8e70cd6103ecf7ed4ab64a4afecb2dfdf",
            ),
            (
                INVOICE,
                INVOICE_HASH,
                10404,
                "10fce80f51bbc42a2ec98a958668999780e88586482a71f6c74672bc5a6f3abf",
                "2cb5437e67ada9071c475694338e29b1802b022184e474571c533352c119083f",
            ),
        ] {
            assert!(
                payloads
                    .iter()
                    .any(|(at, sha)| *at == cursor && sha == body_sha)
            );
            let receipt = store.receipt(reference).await?.ok_or("lost receipt")?;
            assert_eq!(receipt.economic_digest, digest);
            assert_eq!(receipt.vat_rule.hint_codes, ["original"]);
            assert_eq!(receipt.vat_rule.pinned.rounding, RoundingMode::HalfEven);
            assert!(receipt.advance_vat_hints.is_empty());
            let delivery = store
                .delivery(STREAM, cursor)
                .await?
                .ok_or("lost delivery")?;
            assert_eq!(delivery["source_fact_ref"], reference);
            assert_eq!(delivery["outcome"], "POSTED");
            for (field, expected) in [
                ("raw_envelope_jcs", body_sha),
                ("signature_evidence_jcs", proof_sha),
            ] {
                use sha2::{Digest, Sha256};
                assert_eq!(hex::encode(Sha256::digest(&delivery[field])), expected);
            }
        }
        assert_eq!(store.progress(STREAM).await?, Some(expected));
        let checkpoint = store
            .reconciliation(STREAM, CurrencyCode::RUB, 10406, 6)
            .await?
            .ok_or("lost checkpoint")?;
        for (key, value) in [
            ("signed_checkpoint_jcs", "[8]"),
            ("currency", "RUB"),
            ("open_ar", "12"),
            ("unapplied_cash", "1"),
            ("gl_ar", "3"),
            ("gl_cash", "3"),
            ("net_fx", "0"),
            ("quarantine_ar", "9"),
            ("quarantine_cash", "-2"),
            ("delta_6201", "0"),
            ("delta_6202", "0"),
            ("checked_ms", "110"),
        ] {
            assert_eq!(checkpoint[key], value, "{key}");
        }
        assert!(
            store
                .reconciliation(STREAM, CurrencyCode::RUB, 10406, 5)
                .await?
                .is_none()
        );
        let open = store.open_at(STREAM, 10406, 6).await?;
        assert_eq!(
            open.iter().map(|r| r["id"].as_str()).collect::<Vec<_>>(),
            [OPAQUE, OPEN]
        );
        assert_eq!(open[0]["raw_bytes_sha256"], FINGERPRINT);
        for key in [
            "source_fact_ref",
            "economic_content_sha256",
            "currency",
            "ar_delta_minor",
            "cash_delta_minor",
            "delta_basis_jcs",
        ] {
            assert!(!open[0].contains_key(key));
        }
        for (key, value) in [
            ("source_fact_ref", REFUND),
            ("economic_content_sha256", REFUND_HASH),
            ("ar_delta_minor", "9"),
            ("cash_delta_minor", "-2"),
            ("currency", "RUB"),
            ("delta_basis_jcs", "[9,-2]"),
            ("quarantine_reason_code", "VAT_HINT_MISMATCH"),
            ("raw_envelope_jcs", r#"{"hint":"first"}"#),
            ("signature_evidence_jcs", "[11]"),
        ] {
            assert_eq!(open[1][key], value);
        }
        drop(store);
        let identities: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT id,source_fact_ref,economic_content_sha256 FROM finbridge_economic_identity ORDER BY id")
            .fetch_all(tx.conn()).await?;
        let (refund_id, payment_id) = match self.layout {
            Installed::Quarantine => (OPEN, CLOSED),
            Installed::Receipts => (REFUND_IDENTITY, PAYMENT_IDENTITY),
        };
        assert_eq!(
            identities,
            [
                (refund_id.into(), REFUND.into(), REFUND_HASH.into()),
                (payment_id.into(), PAYMENT.into(), PAYMENT_HASH.into())
            ]
        );
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn isolation(&self, membership: bool) -> TestResult {
        let before = rows(&self.admin).await?;
        let mut tx = self.write().await?;
        let policies: Vec<String> = sqlx::query_scalar(
            "SELECT tablename::text FROM pg_policies
             WHERE schemaname='public' AND starts_with(tablename,'finbridge_')
               AND roles=ARRAY['axioma_app']::name[]
             GROUP BY tablename HAVING
             bool_or(policyname='axg_tenant' AND permissive='RESTRICTIVE' AND cmd='ALL'
               AND qual LIKE '%current_org_id%' AND with_check LIKE '%current_org_id%')
             AND bool_or(policyname='imp_tenant_scope' AND permissive='RESTRICTIVE' AND cmd='ALL'
               AND qual LIKE '%axioma.tenant_id%' AND with_check LIKE '%axioma.tenant_id%')
             AND bool_or(permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')
             AND bool_or(permissive='PERMISSIVE' AND cmd='INSERT' AND with_check LIKE '%current_active_persona%')
             AND has_table_privilege(tablename,'SELECT') AND has_table_privilege(tablename,'INSERT')
             ORDER BY 1").fetch_all(tx.conn()).await?;
        let expected = before
            .keys()
            .filter(|k| k.starts_with("finbridge_"))
            .collect::<Vec<_>>();
        assert_eq!(policies.iter().collect::<Vec<_>>(), expected);
        for foreign in [&self.sibling, &self.stranger] {
            let mismatch = storage(&mut tx, foreign)
                .await
                .err()
                .ok_or("foreign context bound")?;
            assert_eq!(
                (mismatch.code.as_str(), mismatch.status),
                ("aifina.authz.access_denied", 403)
            );
        }
        tx.commit().await?;
        for foreign in [&self.sibling, &self.stranger] {
            let mut tx = writer(&self.app, foreign).await?;
            let mut store = storage(&mut tx, foreign).await?;
            assert!(store.receipt(INVOICE).await?.is_none());
            assert!(store.progress(STREAM).await?.is_none());
            assert!(store.opening_deliveries(STREAM, OPEN).await?.is_empty());
            assert!(store.provenance(INVOICE, 10404, 4).await?.is_empty());
            rejected(
                store
                    .record_delivery(
                        STREAM,
                        &Delivery {
                            cursor: 10407,
                            reference: Some(REFUND),
                            envelope: "{}",
                            proof: "[]",
                            outcome: "QUARANTINED",
                            quarantine: Some(OPEN),
                        },
                    )
                    .await,
            );
            // Rollback restores the predecessor without a membership table.
            if membership {
                rejected(
                    store
                        .record_line(INVOICE, &self.primary.credit, None, 10404, 4)
                        .await,
                );
            }
            rejected(store.resolve_quarantine(STREAM, OPEN, 10406, 7, 200).await);
            rejected(
                store
                    .set_progress(STREAM, &initial(), 10406, 10406, 7)
                    .await,
            );
            drop(store);
            let changed = sqlx::query("UPDATE finbridge_stream SET effect_version=7 WHERE id=$1")
                .bind(STREAM)
                .execute(tx.conn())
                .await?;
            assert_eq!(changed.rows_affected(), 0);
            let write = sqlx::query(
                "INSERT INTO finbridge_delivery VALUES
                ('ext_01J00000000000000000000020',$1,$2,$3,10407,$4,'{}','[]',$5,'QUARANTINED')",
            )
            .bind(self.owner.org_id.as_str())
            .bind(self.owner.tenant_id.as_str())
            .bind(STREAM)
            .bind(REFUND)
            .bind(OPEN)
            .execute(tx.conn())
            .await;
            state(write, "42501");
            tx.rollback().await?;
            if membership {
                let mut tx = writer(&self.app, foreign).await?;
                let count: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM finbridge_fact_posting_group")
                        .fetch_one(tx.conn())
                        .await?;
                assert_eq!(count, 0);
                let write = sqlx::query("INSERT INTO finbridge_fact_posting_group (id,org_id,tenant_id,source_fact_ref,posting_group_id)
                    VALUES('ext_01J00000000000000000000021',$1,$2,$3,$4)")
                    .bind(self.owner.org_id.as_str()).bind(self.owner.tenant_id.as_str()).bind(INVOICE).bind(&self.peer.group)
                    .execute(tx.conn()).await;
                state(write, "42501");
                tx.rollback().await?;
            }
        }
        // Keep the correct org to isolate the tenant predicate.
        let mut wrong_tenant = prologue(&self.owner);
        wrong_tenant.tenant_id = self.stranger.tenant_id.to_string();
        let mut tx = aifina_store_pg::begin_read_tx(&self.app, &wrong_tenant).await?;
        let hidden: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM finbridge_inbox_fact),
                    (SELECT count(*) FROM finbridge_quarantine),
                    (SELECT count(*) FROM finbridge_posting_provenance)",
        )
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(hidden, (0, 0, 0));
        tx.commit().await?;
        let mut tx = self.write().await?;
        let write = sqlx::query(
            "INSERT INTO finbridge_economic_identity VALUES
             ('ext_01J00000000000000000000022',$1,$2,$3,$4)",
        )
        .bind(self.owner.org_id.as_str())
        .bind(self.stranger.tenant_id.as_str())
        .bind(INVOICE)
        .bind(INVOICE_HASH)
        .execute(tx.conn())
        .await;
        state(write, "42501");
        tx.rollback().await?;
        assert_eq!(rows(&self.admin).await?, before);
        Ok(())
    }
}
