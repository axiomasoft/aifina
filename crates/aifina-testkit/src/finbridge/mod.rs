//! Supply representative accounting data through the real command bus for both databases.
use crate::vat_scenario::fixtures::{
    BUYER_CONTRACT, BUYER_PARTY, build_ru_vat_release, seed_ru_vat_sql,
};
pub use aifina_bridges::finbridge::fixtures::AccountingSetup;
use aifina_bridges::finbridge::fixtures::{Case, Database, Result, owner};
use aifina_core::{DocumentId, PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use aifina_ports::CommandBus;
use inputs::{configure, configure_chart, documents};
use serde_json::{Value, json};
pub mod inputs;
pub mod release;

/// Standard chart, signed tax release, month close and FX data for settlement scenarios.
pub struct SettlementSetup;

impl AccountingSetup for SettlementSetup {
    async fn seed<D: Database>(
        &self,
        db: &D,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        case: Case,
        signed_at: i64,
    ) -> Result<String> {
        let org = &ctx.org_id;
        let mut release = build_ru_vat_release(signed_at)?;
        if case == Case::ClosedQuarter {
            release::configure(&mut release, "HALF_EVEN", 1)?;
        }
        db.execute(&seed_ru_vat_sql(org, &release, D::PG)?).await?;
        if case == Case::Checkpoint {
            let mut v2: Value =
                serde_json::from_str(aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS)?;
            v2["profileVersion"] = json!(2);
            v2["accounts"]
                .as_array_mut()
                .ok_or("missing baseline accounts")?
                .retain(|a| {
                    !matches!(
                        a["code"].as_str(),
                        Some("M.CASH_IN_TRANSIT" | "M.DEFERRED_REV")
                    )
                });
            configure_chart(bus, ctx, &canonicalize_jcs_string(&v2)?).await?;
        } else {
            configure(bus, ctx).await?;
        }
        if case == Case::Usn {
            db.execute(&crate::usn_scenario::seed(org)?.0).await?;
        }
        let mut links = vec![
            (
                "counterparty",
                "party_01963a80_7c10_7000_8000_001122334455",
                BUYER_PARTY.to_owned(),
            ),
            (
                "contract",
                "contract_saas_2026_0042",
                BUYER_CONTRACT.to_owned(),
            ),
        ];
        let mut docs = documents(true)?;
        for terms in serde_json::from_str::<Vec<_>>(include_str!("matrix_documents.json"))? {
            docs.push((DocumentId::generate(), terms));
        }
        for (doc, (kind, num, ext, day, total, vat)) in docs {
            let (total, vat) = if case == Case::Checkpoint {
                match ext {
                    "9007199254741205" => (10_000_000, 1_803_279),
                    "9007199254741299" => (12_000_000, 2_640_000),
                    _ => (total, vat),
                }
            } else {
                (total, vat)
            };
            db.execute(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id)
            VALUES('{doc}','{org}',1,'{kind}','{num}',1,'{day}','POSTED','RUB',{total},{vat},'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002')")).await?;
            links.push(("document", ext, doc.to_string()));
        }
        for (kind, external, id) in links {
            let link = PrefixedUlid::generate("ext")?;
            db.execute(&format!("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES('{link}','{org}','SUBLEDGER','{kind}','{external}','{id}',1)")).await?;
        }
        let months: &[&str] = match case {
            Case::Osno | Case::Checkpoint => &["2025-12", "2026-04"],
            Case::Usn => &["2025-12", "2026-04", "2026-05", "2026-06"],
            Case::ClosedQuarter => &["2026-04", "2026-05", "2026-06", "2026-07"],
        };
        for month in months {
            db.execute(&format!("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES('{org}','RSBU','{month}','OPEN',1,'books',1)")).await?;
        }
        if case != Case::ClosedQuarter {
            let gross = if case == Case::Checkpoint {
                10_000_000
            } else {
                1
            };
            db.execute(&inputs::capture_bank_sql(org, gross)).await?;
            db.execute(include_str!("matrix_bank.sql")).await?;
            let accounts = [("007","off_balance","off_balance"),("76.19","balance","active_passive")].map(|(code,class,kind)|json!({"code":code,"bookScope":"SHARED","accountClass":class,"accountKind":kind,"nameI18n":{"en":code},"parentCode":null,"isPostable":true,"disallowNegativeBalance":false,"isTaxTracked":false,"fxRevalMode":"none","deferredTaxCategory":"excluded","subkontoSchema":{"requiredDims":[],"turnoversOnly":false},"reportingRole":"none"}));
            let profile = canonicalize_jcs_string(
                &json!({"profileId":"finbridge_observation","profileVersion":1,"defaultBookScope":"SHARED","accounts":accounts}),
            )?;
            owner(
                bus,
                ctx,
                "coa.profile.bootstrap",
                json!({"profileJcs":profile,"effectiveOn":"2026-01-01","currency":"RUB"}),
            )
            .await?;
        }
        owner(bus, ctx, "tax.install_pack", release.request).await?;
        let preset = if case == Case::Usn {
            "ru_usn_vat_general"
        } else {
            "ru_osno_vat_22"
        };
        for (period, start, end) in [
            ("2026-Q2", "2026-04-01", "2026-06-30"),
            ("2025-Q4", "2025-10-01", "2025-12-31"),
        ] {
            if case != Case::Osno && period == "2025-Q4" {
                continue;
            }
            owner(bus,ctx,"tax.provision_filing_unit",json!({"packCode":"pack.ru.vat.2026","preset":preset,"period":period,"start":start,"end":end})).await?;
        }
        Ok(release.digest)
    }

    async fn install_rounding(
        &self,
        db: &impl Database,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        signed_at: i64,
        old: &str,
        mode: &str,
    ) -> Result<String> {
        let mut next = build_ru_vat_release(signed_at)?;
        release::configure(&mut next, mode, 2)?;
        db.execute(&format!("INSERT INTO regc_package(id,created_at,version,channel,scope,
            content_schema_version,signature_meta,manifest_hash,pack_kind)
            SELECT '{}',created_at,'{}',channel,scope,content_schema_version,signature_meta,'{}',pack_kind
            FROM regc_package WHERE manifest_hash='{old}'", aifina_core::TaxId::generate(), next.version, next.digest)).await?;
        owner(bus, ctx, "tax.install_pack", next.request).await?;
        db.expect(
            &format!(
                "SELECT r.rounding_mode FROM tax_pack_install p
            JOIN tax_rule r ON r.pack_install_id=p.id AND r.org_id=p.org_id
            WHERE p.org_id='{}' AND p.status='ACTIVE' AND p.content_sha256='{}'
            AND r.tax_code='ru.vat.22_122.advance' AND r.superseded_at IS NULL",
                ctx.org_id, next.digest
            ),
            &[mode],
        )
        .await?;
        Ok(next.digest)
    }

    async fn month_close(
        &self,
        db: &impl Database,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
    ) -> Result {
        use crate::month_close_fixtures::{
            close_elections_json, march_stage_data, seed_month_close_tax_pack_sql,
        };
        db.execute(&seed_month_close_tax_pack_sql()).await?;
        owner(
            bus,
            ctx,
            "ledger.month_close.policy.configure",
            json!({"effectiveOn":"2026-03-31","elections":close_elections_json()}),
        )
        .await?;
        let ids = [
            PrefixedUlid::generate("ast")?.to_string(),
            PrefixedUlid::generate("ast")?.to_string(),
            PrefixedUlid::generate("ast")?.to_string(),
        ];
        let data = march_stage_data(
            "dir_01J00000000000000000000002",
            "art_01J00000000000000000000002",
            &ids,
        )?;
        owner(
            bus,
            ctx,
            "ledger.month_close.inputs.set",
            json!({"bookCode":"RSBU","postingPeriod":"2026-03","stageData":data}),
        )
        .await?;
        Ok(())
    }

    async fn open_fx_item<D: Database>(
        &self,
        db: &D,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        invoice: &str,
    ) -> Result {
        use crate::settlement_scenario::fx::{fx_policy_call, seed_fx_reference_sql};
        db.execute(&seed_fx_reference_sql(D::PG, &ctx.org_id)?)
            .await?;
        let policy = fx_policy_call("fx", "OSNO", false);
        owner(bus, ctx, policy.key, policy.body).await?;
        let org = &ctx.org_id;
        db.execute(&format!("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
            SELECT '{}',f.org_id,e.book_code,'AR_INVOICE','{BUYER_PARTY}','{BUYER_CONTRACT}','{}',e.id,'2026-04-05','USD','MONETARY_SPOT',1,1,1,1,1,1,'OPEN',1,1 FROM finbridge_inbox_fact f JOIN fin_journal_entry e ON e.org_id=f.org_id AND e.posting_group_id=f.posting_group_id AND e.book_code='RSBU' WHERE f.org_id='{org}' AND f.source_fact_ref='{invoice}' LIMIT 1",PrefixedUlid::generate("itm")?,DocumentId::generate())).await?;
        Ok(())
    }
}
