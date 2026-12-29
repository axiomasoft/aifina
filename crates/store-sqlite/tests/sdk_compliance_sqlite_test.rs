//! Full domain-ports compliance suite + restart survival test for persistent `SqliteSdkStore`.

use std::sync::Arc;

use aifina_sdk_domain::{
    AccountPlanPort, AccumulationBalanceQuery, AccumulationRegisterPort, DocumentStorePort,
    LedgerPostingPort, OrgDirectoryPort, PartyDirectoryPort, PrintFormPort, PrintRenderRequest,
    SettingsStorePort,
};
use aifina_sdk_metadata::PrintOutputFormat;
use aifina_sdk_testing::{ComplianceSuitePorts, TestActorBuilder, run_domain_ports_compliance_suite};
use aifina_store_sqlite::sdk_adapters::SqliteSdkStore;
use erp_sdk_core::{BusinessDate, CurrencyCode, PageRequest};
use erp_sdk_ports::FileCustodyPort;
use erp_sdk_runtime::InMemoryFileCustodyPort;
use std::collections::BTreeMap;

#[tokio::test]
async fn sqlite_sdk_store_passes_compliance_print_and_survives_restart()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("sdk_compliance.sqlite");
    let custody: Arc<dyn FileCustodyPort> = Arc::new(InMemoryFileCustodyPort::default());

    let (ctx_org_a, _) = TestActorBuilder::owner().with_org_suffix(1).build_pair();
    let (ctx_org_b, _) = TestActorBuilder::owner()
        .with_tenant_suffix(2)
        .with_org_suffix(2)
        .build_pair();
    let store = Arc::new(SqliteSdkStore::open_file(&db_path, Arc::clone(&custody))?);
    let bundle = ComplianceSuitePorts {
        orgs: Arc::clone(&store) as _,
        parties: Arc::clone(&store) as _,
        stock: Arc::clone(&store) as _,
        accounts: Arc::clone(&store) as _,
        currency_rates: Arc::clone(&store) as _,
        custom_catalogs: Arc::clone(&store) as _,
        documents: Arc::clone(&store) as _,
        ledger: Arc::clone(&store) as _,
        accumulation_registers: Arc::clone(&store) as _,
        info_registers: Arc::clone(&store) as _,
        reports: Arc::clone(&store) as _,
        print_forms: Arc::clone(&store) as _,
        calculation_registers: Arc::clone(&store) as _,
        settings: Arc::clone(&store) as _,
        derivations: Arc::clone(&store) as _,
        outbox: Arc::clone(&store) as _,
        tx_manager: Arc::clone(&store) as _,
        ctx_org_a,
        ctx_org_b,
    };

    run_domain_ports_compliance_suite(&bundle).await?;

    // Verify real PDF/A-2u and XLSX print artifacts are stored in FileCustodyPort.
    let (ctx, _) = TestActorBuilder::owner().with_org_suffix(1).build_pair();
    let docs = store
        .query_documents(
            &ctx,
            aifina_sdk_domain::DocumentQuery {
                doc_kind: None,
                status: None,
                from_date: None,
                to_date: None,
                party_id: None,
                page: PageRequest {
                    cursor: None,
                    limit: 10,
                    sort: Vec::new(),
                },
            },
        )
        .await?;
    if let Some(doc) = docs.items.first() {
        let pdf = store
            .render_document(
                &ctx,
                PrintRenderRequest {
                    template_key: "std.pdf".to_owned(),
                    document_id: doc.id.clone(),
                    format: PrintOutputFormat::PdfA2u,
                    params: BTreeMap::new(),
                },
            )
            .await?;
        let pdf_bytes = custody
            .get_blob_stream(&ctx.org_id, &erp_sdk_ports::CustodyBlobRef(pdf.artifact_ref), None, None)
            .await?;
        assert!(pdf_bytes.starts_with(b"%PDF-"));

        let xlsx = store
            .render_document(
                &ctx,
                PrintRenderRequest {
                    template_key: "std.xlsx".to_owned(),
                    document_id: doc.id.clone(),
                    format: PrintOutputFormat::Xlsx,
                    params: BTreeMap::new(),
                },
            )
            .await?;
        let xlsx_bytes = custody
            .get_blob_stream(&ctx.org_id, &erp_sdk_ports::CustodyBlobRef(xlsx.artifact_ref), None, None)
            .await?;
        assert!(xlsx_bytes.starts_with(b"PK"));
    }

    // Snapshot counts before restart.
    let org_count_before = store.list_orgs(&ctx).await?.len();
    let acc_count_before = store.list_accounts(&ctx).await?.len();
    let settings_before = store.list_settings(&ctx, "").await?.len();
    let parties_before = store
        .search_parties(
            &ctx,
            "",
            PageRequest {
                cursor: None,
                limit: 100,
                sort: Vec::new(),
            },
        )
        .await?
        .items
        .len();
    let trial_before = store
        .get_trial_balance(
            &ctx,
            BusinessDate::new(2020, 1, 1)?,
            BusinessDate::new(2030, 12, 31)?,
        )
        .await?
        .len();
    let _bal_before = store
        .query_balances(
            &ctx,
            AccumulationBalanceQuery {
                register_key: "comp.stock".to_owned(),
                as_of: BusinessDate::new(2030, 12, 31)?,
                dimension_filter: BTreeMap::new(),
            },
        )
        .await?;
    let _ = CurrencyCode::USD;

    // Simulate full process restart: drop SQLite handle completely and reopen same file!
    drop(bundle);
    drop(store);

    let reopened = Arc::new(SqliteSdkStore::open_file(&db_path, Arc::clone(&custody))?);
    assert_eq!(reopened.list_orgs(&ctx).await?.len(), org_count_before);
    assert_eq!(reopened.list_accounts(&ctx).await?.len(), acc_count_before);
    assert_eq!(reopened.list_settings(&ctx, "").await?.len(), settings_before);
    assert_eq!(
        reopened
            .search_parties(
                &ctx,
                "",
                PageRequest {
                    cursor: None,
                    limit: 100,
                    sort: Vec::new(),
                },
            )
            .await?
            .items
            .len(),
        parties_before
    );
    assert_eq!(
        reopened
            .get_trial_balance(
                &ctx,
                BusinessDate::new(2020, 1, 1)?,
                BusinessDate::new(2030, 12, 31)?,
            )
            .await?
            .len(),
        trial_before
    );
    Ok(())
}
