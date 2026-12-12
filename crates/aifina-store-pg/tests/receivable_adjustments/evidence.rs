use super::*;
use aifina_core::{JournalEntryId, OrgId, TenantId};
use aifina_store_pg::{TenantPrologueCtx, begin_write_tx};
use std::collections::BTreeMap;

impl Scenario {
    pub(super) async fn state(&self) -> TestResult<BTreeMap<&'static str, Vec<String>>> {
        let db = self.db();
        let mut rows = BTreeMap::new();
        for table in [
            "fin_posting_group",
            "fin_journal_sequence",
            "fin_entry_seal",
            "fin_journal_entry",
            "fin_journal_line",
            "fin_journal_corr_pair",
            "fin_group_anchor",
            "fin_storno_ceiling",
            "fin_open_item",
            "fin_settlement_batch",
            "fin_settlement_leg",
            "rpt_rollup_account_day",
            "rpt_rollup_analytic_month",
            "rpt_rollup_corr_month",
            "finbridge_inbox_fact",
            "finbridge_balance",
            "finbridge_fact_posting_group",
            "finbridge_posting_provenance",
            "finbridge_deferred_rev_schedule",
            "finbridge_installment",
            "finbridge_recognition",
            "finbridge_schedule_adjustment",
            "finbridge_stream",
            "finbridge_delivery",
            "finbridge_economic_identity",
            "finbridge_quarantine",
            "tax_event",
            "tax_ledger_entry",
            "tax_entry_tag",
            "tax_threshold_state",
            "ru_usn_kudir_entry",
            "ru_vat_invoice",
            "ru_vat_sales_book",
            "ru_vat_book_line_rate",
            "ru_vat_advance_ledger",
            "ru_vat_deduction_cap",
            "ru_vat_purchase_book",
            "ru_vat_advance_clear",
            "fin_period_lock",
            "fin_tax_period_lock",
            "tax_period_lock",
            "cmd_receipt",
            "sys_outbox",
            "sys_tenant_sync_seq",
            "sync_entity_changelog",
        ] {
            rows.insert(table, db.snapshot(table).await?);
        }
        Ok(rows)
    }

    pub(super) async fn inspect(&self, filters: Value) -> TestResult<Value> {
        Ok(self
            .main
            .inspect(&self.host.query, &self.actor(), filters)
            .await?
            .data)
    }

    pub(super) async fn rejected_peer(&self) -> TestResult {
        let page = self
            .peer
            .inspect(&self.host.query, &self.actor(), json!({}))
            .await?;
        assert_eq!(page.data, Value::Null);
        self.db()
            .expect("SELECT count(*)::text FROM finbridge_stream", &["1"])
            .await
    }

    pub(super) async fn progress(&self, cursor: &str, version: &str) -> TestResult {
        let p = self.inspect(json!({})).await?;
        assert_eq!(p["processed"], cursor);
        assert_eq!(p["pending"], cursor);
        assert_eq!(p["confirmed"], "0");
        assert_eq!(p["effectVersion"], version);
        assert_eq!(p["openings"], json!([]));
        Ok(())
    }

    // Use the journal itself for line identities, and literal account/amount
    // expectations for both books. Neither cutoff coordinate alone is sufficient.
    pub(super) async fn pairs(
        &self,
        svc: &Arc<Service>,
        reference: &str,
        cursor: i64,
        version: i64,
        expected: &[&str],
    ) -> TestResult {
        let stmt = format!(
            "WITH pairs(book,dr,cr,n) AS ({})
            SELECT concat_ws('/',book,dr,cr,n) FROM pairs ORDER BY 1",
            sql::EXPOSURE_PAIRS.replace("?1", "$1")
        );
        let actual: Vec<String> = sqlx::query_scalar(AssertSqlSafe(stmt))
            .bind(reference)
            .fetch_all(&self.host.owner)
            .await?;
        let mut sorted = expected.to_vec();
        sorted.sort_unstable();
        assert_eq!(actual, sorted, "{reference}");
        let journal: Vec<String> = sqlx::query_scalar(
            "SELECT l.id FROM finbridge_fact_posting_group m JOIN fin_journal_entry j
             ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id
             JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id
             WHERE m.source_fact_ref=$1 ORDER BY l.id",
        )
        .bind(reference)
        .fetch_all(&self.host.owner)
        .await?;
        assert_eq!(journal.len(), 2 * expected.len());
        for (c, v) in [
            (cursor - 1, version),
            (cursor, version - 1),
            (cursor, version),
        ] {
            let filter = json!({"sourceFactRef":reference,"cursor":c,"effectVersion":v});
            let page = svc
                .inspect(&self.host.query, &self.actor(), filter)
                .await?
                .data;
            assert_eq!(
                page["cutoff"],
                json!({"cursor":c.to_string(),"effectVersion":v.to_string()})
            );
            if (c, v) != (cursor, version) {
                assert_eq!(page["lines"], json!([]));
                continue;
            }
            let mut ids = Vec::new();
            for line in page["lines"].as_array().ok_or("missing lines")? {
                assert_eq!(line["cursor_seq"], cursor.to_string());
                ids.push(line["line_id"].as_str().ok_or("missing line id")?);
            }
            ids.sort_unstable();
            assert_eq!(ids, journal);
        }
        Ok(())
    }

    // A negative entry must point to the exact original sealed line.
    // Group by original date to distinguish recognition from shipment storno.
    pub(super) async fn reversals(&self, ship: &str, expected: &[&str]) -> TestResult {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws('/', j.occurred_on, count(*)) FROM finbridge_inbox_fact cn
             JOIN finbridge_posting_provenance p USING (tenant_id, org_id, source_fact_ref)
             JOIN fin_journal_line l ON l.org_id=p.org_id AND l.id=p.line_id AND l.entry_id=p.entry_id
             JOIN finbridge_posting_provenance original ON original.org_id=l.org_id
               AND original.line_id=l.storno_of_line_id AND original.source_fact_ref=$1
             JOIN fin_journal_entry j ON j.org_id=original.org_id AND j.id=original.entry_id
             JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
             JOIN fin_journal_line src ON src.org_id=j.org_id AND src.entry_id=j.id
               AND src.id=original.line_id AND src.side=l.side AND src.account_version_id=l.account_version_id
             WHERE cn.fact_kind='credit_note.issued' AND l.is_red_storno AND l.amount_minor<0
               AND src.amount_minor>=-l.amount_minor AND src.currency=l.currency
             GROUP BY j.occurred_on ORDER BY j.occurred_on")
            .bind(ship).fetch_all(&self.host.owner).await?;
        assert_eq!(rows, expected);
        Ok(())
    }

    pub(super) async fn isolation(&self, reference: &str, counts: [i64; 4]) -> TestResult {
        let actor = self.actor();
        let sibling = TenantCtx {
            org_id: OrgId::generate(),
            ..actor.clone()
        };
        let other = TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            ..actor.clone()
        };
        for ctx in [&sibling, &other] {
            metadata_database::seed_pg_org_and_accounts(
                &self.host.owner,
                ctx.tenant_id.as_str(),
                ctx.org_id.as_str(),
                1,
                "ACTIVE",
                false,
            )
            .await?;
        }
        let unbound = TenantCtx {
            tenant_id: TenantId::generate(),
            ..actor.clone()
        };
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&unbound, 1, false)?;
        let mut read = aifina_store_pg::begin_read_tx(&self.host.runtime, &prologue).await?;
        let leaked: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_posting_provenance")
            .fetch_one(read.conn())
            .await?;
        assert_eq!(leaked, 0);
        read.commit().await?;
        for (ctx, visible, state) in [
            (&actor, 1, "23503"),
            (&sibling, 0, "42501"),
            (&other, 0, "42501"),
        ] {
            let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
            let mut tx = begin_write_tx(&self.host.runtime, &prologue).await?;
            if visible == 1 {
                let policies:Vec<String>=sqlx::query_scalar(
                    "SELECT c.relname::text FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
                     WHERE c.relnamespace='public'::regnamespace AND p.schemaname='public' AND p.roles='{axioma_app}'
                       AND current_setting('server_version_num')::int/10000=19
                       AND c.relname IN ('finbridge_balance','finbridge_installment','finbridge_recognition',
                            'finbridge_schedule_adjustment','finbridge_posting_provenance','finbridge_fact_posting_group')
                       AND c.relforcerowsecurity AND row_security_active(c.oid)
                       AND has_table_privilege(c.oid,'SELECT') AND has_table_privilege(c.oid,'INSERT')
                       AND has_table_privilege(c.oid,'UPDATE')=(c.relname IN ('finbridge_balance','finbridge_installment'))
                     GROUP BY c.relname HAVING
                       bool_or(permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%current_org_id%' AND with_check=qual)
                       AND bool_or(permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%axioma.tenant_id%' AND with_check=qual)
                       AND bool_or(permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')
                       AND bool_or(permissive='PERMISSIVE' AND cmd='INSERT' AND with_check LIKE '%current_active_persona%')
                     ORDER BY 1").fetch_all(tx.conn()).await?;
                assert_eq!(
                    policies,
                    [
                        "finbridge_balance",
                        "finbridge_fact_posting_group",
                        "finbridge_installment",
                        "finbridge_posting_provenance",
                        "finbridge_recognition",
                        "finbridge_schedule_adjustment"
                    ]
                );
            }
            let rows:Vec<i64>=sqlx::query_scalar(
                "SELECT ARRAY[(SELECT count(*) FROM finbridge_posting_provenance),
                (SELECT count(*) FROM finbridge_installment),(SELECT count(*) FROM finbridge_recognition),
                (SELECT count(*) FROM finbridge_schedule_adjustment)]").fetch_one(tx.conn()).await?;
            assert_eq!(rows, if visible == 1 { counts } else { [0; 4] });
            let update = sqlx::query(
                "UPDATE finbridge_balance SET gross_minor=gross_minor WHERE source_fact_ref=$1",
            )
            .bind(reference)
            .execute(tx.conn())
            .await?;
            assert_eq!(update.rows_affected(), visible);
            let err=sqlx::query("INSERT INTO finbridge_fact_posting_group(id,org_id,tenant_id,source_fact_ref,posting_group_id)
                VALUES($1,$2,$3,$4,$5)")
                .bind(PrefixedUlid::generate("ext")?.as_str()).bind(actor.org_id.as_str())
                .bind(actor.tenant_id.as_str()).bind(reference).bind(JournalEntryId::generate().as_str())
                .execute(tx.conn()).await.err().ok_or("invalid group accepted")?;
            let db = err.as_database_error().ok_or("missing SQLSTATE")?;
            assert_eq!(db.code().as_deref(), Some(state), "{err}");
            if visible == 1 {
                assert!(
                    db.constraint()
                        .is_some_and(|c| c.contains("posting_group_id"))
                );
            }
            tx.rollback().await?;
        }
        Ok(())
    }
}
