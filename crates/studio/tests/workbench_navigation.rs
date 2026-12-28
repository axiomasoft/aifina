//! Renderer-facing contracts at the Studio query and command boundaries.
#[path = "support/persona.rs"]
mod persona;

use aifina_core::{BusinessDate, DocumentId, ProblemDetails, TenantCtx};
use persona::{ReceiptBus, context};
use aifina_ports::{BoxFuture, CommandEnvelope, QueryPage, QueryRequest, SemanticQuery};
use serde_json::{Value, json};
use std::sync::Mutex;
use aifina_studio::{
    adapters::persona::resolve,
    axf_compiler::{AxfCompiler, ShellMutation, ShellPersona},
    chief_workbench_schema,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const CHIEF: &str = "studio.chief_workbench";
const DENIED: &str = "aifina.auth.permission_denied";

// Supply fixed query results without implementing the document store's keyset logic.
struct Reads {
    drafts: Value,
    requests: Mutex<Vec<(String, Value)>>,
}

impl SemanticQuery for Reads {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: QueryRequest,
    ) -> BoxFuture<'a, std::result::Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(ctx.org_id.as_str(), "org_00000000010000000000000002");
            assert_eq!(request.limit, 3);
            assert_eq!(request.cursor, None);
            let data = match request.view_key.as_str() {
                "docs.workbench.drafts" => json!({"items":self.drafts}),
                "docs.workbench.search" => {
                    json!({"items":[{"id":"doc_00000000010000000000000007","label":"UPD-7"}]})
                }
                "docs.workbench.dimensions" => json!({"items":[]}),
                "studio.posting_preview.mgmt" => json!({"items":[{"debit_account":"41"}]}),
                _ => {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.permission_denied",
                        "unexpected read",
                    ));
                }
            };
            self.requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((request.view_key, request.filters));
            Ok(QueryPage {
                data,
                next_cursor: None,
            })
        })
    }
}

impl Reads {
    fn new(drafts: Value) -> Self {
        Self {
            drafts,
            requests: Mutex::default(),
        }
    }

    async fn page(&self, key: &str, term: &str, grants: &[&str]) -> Result<Value> {
        let page = resolve(
            self,
            &context("chief_accountant"),
            key,
            term,
            BusinessDate::new(2026, 5, 4)?,
            |ability| grants.contains(&ability),
        )
        .await?;
        Ok(serde_json::to_value(page)?)
    }

    fn requests(self) -> Result<Vec<(String, Value)>> {
        self.requests
            .into_inner()
            .map_err(|_| "query log poisoned".into())
    }
}

#[tokio::test]
async fn palette_selection_requests_inclusive_bookmark_and_permitted_preview() -> Result {
    let grants = ["doc.primary.read", "report.mgmt.read"];
    let reads = Reads::new(
        json!([{"id":"doc_00000000010000000000000007","number":"UPD-7",
        "ocrBoxes":[{"field":"doc_number","label":"Number","bounds":[4,8,90,20]}]}]),
    );
    let palette = reads.page("studio.palette", "UPD-7", &grants).await?;
    let selected = palette["items"][0]["id"]
        .as_str()
        .ok_or("missing palette ID")?;
    let page = reads.page(CHIEF, &format!("={selected}"), &grants).await?;
    assert_eq!(
        page["drafts"],
        json!([{"id":"doc_00000000010000000000000007","number":"UPD-7",
        "ocrBoxes":[{"field":"doc_number","label":"Number","bounds":[4,8,90,20]}],
        "mgmt_preview":[{"debit_account":"41"}]}])
    );
    let nodes = page["screen"]["document"]["schemaJson"]["root"]["children"]
        .as_array()
        .ok_or("no root")?;
    assert_eq!(
        nodes.iter().map(|n| n["id"].as_str()).collect::<Vec<_>>(),
        [Some("source_pane"), Some("detail_pane")]
    );
    assert_eq!(page["dimensions"], json!([]));
    assert_eq!(
        reads.requests()?,
        [
            ("docs.workbench.search".into(), json!({"id":"UPD-7"})),
            (
                "docs.workbench.drafts".into(),
                json!({"id":"=doc_00000000010000000000000007"})
            ),
            (
                "studio.posting_preview.mgmt".into(),
                json!({"id":"doc_00000000010000000000000007"})
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn editable_pages_preserve_schema_and_three_draft_request_limit() -> Result {
    let grants = [
        "doc.primary.read",
        "doc.primary.post",
        "inventory.stock.read",
    ];
    let expect = [
        ("", "123"),
        ("3", "456"),
        ("6", "789"),
        ("9", "A"),
        ("A", ""),
    ];
    for (seed, prefix) in (1..=10).zip("123456789A".chars()) {
        let mut after = String::new();
        let mut records = (1..=10).map(|n| DocumentId::from_parts(seed, 0, n));
        for (cursor, rows) in expect {
            let expected_term = if cursor.is_empty() {
                String::new()
            } else {
                format!("doc_000000000{prefix}000000000000000{cursor}")
            };
            let mut drafts = Vec::new();
            for id in records.by_ref().take(3) {
                drafts.push(json!({"id":id, "revision":1}));
            }
            let reads = Reads::new(Value::Array(drafts));
            let page = reads.page(CHIEF, &after, &grants).await?;
            let screen = &page["screen"];
            assert_eq!(screen["dialogs"], json!([]));
            assert_eq!(screen["mutationPort"], "CommandBus");
            let keyboard = &screen["bindings"]["page_root"];
            assert_eq!(keyboard["palette"], "Ctrl+K");
            assert_eq!(keyboard["inlineLookup"], "F4");
            assert_eq!(keyboard["modes"], json!(["GridNavMode", "CellEditMode"]));
            let toolbar = &screen["document"]["schemaJson"]["root"]["children"][2];
            assert_eq!(
                toolbar["actions"],
                json!([{"actionId":"post_primary","label":"Post document",
                "emphasis":"primary","shortcut":"Ctrl+Enter","command":"docs.post_primary"}])
            );
            let actual = page["drafts"].as_array().ok_or("missing drafts")?;
            assert_eq!(actual.len(), rows.len());
            for (draft, digit) in actual.iter().zip(rows.chars()) {
                assert_eq!(
                    draft["id"],
                    format!("doc_000000000{prefix}000000000000000{digit}")
                );
            }
            if let Some(last) = actual.last() {
                after = last["id"].as_str().ok_or("missing keyset ID")?.to_owned();
            }
            assert_eq!(
                reads.requests()?,
                [
                    ("docs.workbench.drafts".into(), json!({"id":expected_term})),
                    ("docs.workbench.dimensions".into(), json!({})),
                ]
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn unauthorized_navigation_never_reads_drafts() -> Result {
    for (role, key, read) in [
        ("owner", CHIEF, true),
        ("owner", "studio.palette", true),
        ("chief_accountant", CHIEF, false),
        ("chief_accountant", "studio.palette", false),
    ] {
        let reads = Reads::new(json!([]));
        let error = resolve(
            &reads,
            &context(role),
            key,
            "",
            BusinessDate::new(2026, 5, 4)?,
            |_| read,
        )
        .await
        .err()
        .ok_or("screen unexpectedly granted")?;
        assert_eq!((error.code.as_str(), error.status), (DENIED, 403));
        assert!(reads.requests()?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn posting_requires_visible_action_and_matching_command() -> Result {
    let ctx = context("chief_accountant");
    let bus = ReceiptBus::default();
    for (hidden, command) in [
        ("post_primary", "docs.post_primary"),
        ("posting_toolbar", "docs.post_primary"),
        ("", "bank.push_payment_order_draft"),
        ("", "docs.post_primary"),
    ] {
        let shell = chief_workbench_schema(&AxfCompiler {
            persona: ShellPersona::ChiefAccountant,
            eligible: &|_| true,
            in_budget: &|_| true,
            pdp: &|id| id != hidden,
        })?;
        let result = shell
            .dispatch(
                &bus,
                &ctx,
                "post_primary",
                ShellMutation::PostPrimary(CommandEnvelope {
                    command_key: command.into(),
                    idempotency_key: "post-once".into(),
                    payload: json!({"expectedDraftRevision":7,"resources":{}}),
                }),
            )
            .await;
        if hidden.is_empty() && command == "docs.post_primary" {
            assert_eq!(result?.status_code, 202);
        } else {
            assert_eq!(result.err().ok_or("unexpected dispatch")?.code, DENIED);
            assert!(bus.0.lock().map_err(|_| "bus poisoned")?.is_empty());
        }
    }
    let commands = bus.0.into_inner().map_err(|_| "bus poisoned")?;
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].command_key, "docs.post_primary");
    assert_eq!(commands[0].idempotency_key, "post-once");
    assert_eq!(
        commands[0].payload,
        json!({"expectedDraftRevision":7,"resources":{}})
    );
    Ok(())
}

#[tokio::test]
async fn owner_cockpit_gates_tax_reserve_and_restricts_standalone_owner() -> Result {
    struct CockpitReads;
    impl SemanticQuery for CockpitReads {
        fn execute<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            request: QueryRequest,
        ) -> BoxFuture<'a, std::result::Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                assert_eq!(request.view_key, "studio.owner_cockpit");
                Ok(QueryPage {
                    data: json!({
                        "bindings": {
                            "free_cash": {"value": {"minor": "100", "currency": "RUB"}},
                            "tax_reserve": {"value": {"minor": "18000000", "currency": "RUB"}}
                        },
                        "document": {
                            "schemaJson": {
                                "root": {
                                    "component": "AfPage",
                                    "children": [{
                                        "component": "AfSection",
                                        "id": "signal_strip",
                                        "children": [
                                            {"id": "free_cash_card"},
                                            {"id": "tax_reserve_card"}
                                        ]
                                    }]
                                }
                            }
                        }
                    }),
                    next_cursor: None,
                })
            })
        }
    }

    let day = BusinessDate::new(2026, 12, 26)?;
    let with_tax = serde_json::to_value(
        resolve(
            &CockpitReads,
            &context("owner"),
            "studio.owner_cockpit",
            "",
            day,
            |ability| {
                matches!(
                    ability,
                    "treasury.calendar.read" | "report.mgmt.read" | "tax.register.read"
                )
            },
        )
        .await?,
    )?;
    assert_eq!(with_tax["taxRegisterAllowed"], json!(true));
    assert!(with_tax["screen"]["bindings"].get("tax_reserve").is_some());

    let without_tax = serde_json::to_value(
        resolve(
            &CockpitReads,
            &context("owner"),
            "studio.owner_cockpit",
            "",
            day,
            |ability| matches!(ability, "treasury.calendar.read" | "report.mgmt.read"),
        )
        .await?,
    )?;
    assert_eq!(without_tax["taxRegisterAllowed"], json!(false));
    assert!(
        without_tax["screen"]["bindings"]
            .get("tax_reserve")
            .is_none()
    );
    let cards = without_tax["screen"]["document"]["schemaJson"]["root"]["children"][0]["children"]
        .as_array()
        .ok_or("missing cards")?;
    assert!(cards.iter().all(|c| c["id"] != "tax_reserve_card"));
    assert!(cards.iter().any(|c| c["id"] == "free_cash_card"));

    // standalone_owner may access owner/chief screens only, never admin screens.
    let mut local_ctx = context("standalone_owner");
    local_ctx.active_role_id = "standalone_owner".into();
    for forbidden in ["org_admin", "instance_admin", "warehouse_marketplace"] {
        let err = resolve(&CockpitReads, &local_ctx, forbidden, "", day, |_| true)
            .await
            .err()
            .ok_or("standalone_owner bypassed screen check")?;
        assert_eq!((err.code.as_str(), err.status), (DENIED, 403));
    }
    Ok(())
}

#[tokio::test]
async fn primary_accountant_primary_docs_route_and_palette_boundaries() -> Result {
    let day = BusinessDate::new(2026, 12, 20)?;
    let mut ctx = context("primary_accountant");
    ctx.active_role_id = "primary_accountant".into();

    // Missing doc.primary.read fails closed with 0 store reads.
    let denied_reads = Reads::new(json!([]));
    let err = resolve(
        &denied_reads,
        &ctx,
        "primary_accountant",
        "",
        day,
        |ability| ability == "doc.primary.draft",
    )
    .await
    .err()
    .ok_or("expected 403 without doc.primary.read")?;
    assert_eq!((err.code.as_str(), err.status), (DENIED, 403));
    assert!(denied_reads.requests()?.is_empty());

    // Read-only grant exposes queue without posting toolbar or draft creation.
    let doc_id = DocumentId::from_parts(1, 0, 7);
    let ro_reads = Reads::new(json!([{"id": doc_id, "revision": 1}]));
    let ro_page = serde_json::to_value(
        resolve(&ro_reads, &ctx, "primary_accountant", "", day, |ability| {
            ability == "doc.primary.read"
        })
        .await?,
    )?;
    assert_eq!(ro_page["canCreateDraft"], json!(false));
    assert_eq!(
        ro_page["screen"]["document"]["formKey"],
        json!("primary_accountant")
    );
    assert_eq!(
        ro_page["screen"]["document"]["schemaJson"]["schemaId"],
        json!("primary_accountant")
    );
    assert_eq!(
        ro_page["navigation"]["screenId"],
        json!("aifina.primary_accountant.primary_docs")
    );
    assert_eq!(
        ro_page["navigation"]["primary"]["actionId"],
        json!("new_receipt")
    );
    assert_eq!(
        ro_page["navigation"]["whenEmpty"],
        json!("Ввести первый документ")
    );
    assert_eq!(
        ro_page["sectionEndpoints"]["handoff"],
        json!("/api/v1/docs/primary/{docId}/handoff")
    );
    let children = ro_page["screen"]["document"]["schemaJson"]["root"]["children"]
        .as_array()
        .ok_or("missing root children")?;
    assert!(children.iter().all(|n| n["id"] != "posting_toolbar"));
    assert_eq!(
        ro_reads.requests()?,
        [("docs.workbench.drafts".into(), json!({"id": ""}))]
    );

    // Draft grant sets canCreateDraft=true and reads dimensions when inventory.stock.read is granted.
    let rw_reads = Reads::new(json!([]));
    let rw_page = serde_json::to_value(
        resolve(&rw_reads, &ctx, "primary_accountant", "", day, |ability| {
            matches!(
                ability,
                "doc.primary.read" | "doc.primary.draft" | "inventory.stock.read"
            )
        })
        .await?,
    )?;
    assert_eq!(rw_page["canCreateDraft"], json!(true));
    assert_eq!(
        rw_reads.requests()?,
        [
            ("docs.workbench.drafts".into(), json!({"id": ""})),
            ("docs.workbench.dimensions".into(), json!({})),
        ]
    );

    // Palette lookup is permitted with doc.primary.read; journal and chief workbench stay denied.
    let pal_reads = Reads::new(json!([]));
    let pal = serde_json::to_value(
        resolve(
            &pal_reads,
            &ctx,
            "studio.palette",
            "UPD-7",
            day,
            |ability| ability == "doc.primary.read",
        )
        .await?,
    )?;
    assert_eq!(pal["items"][0]["label"], json!("UPD-7"));
    for forbidden in ["studio.journal", CHIEF] {
        let e = resolve(&pal_reads, &ctx, forbidden, "", day, |_| true)
            .await
            .err()
            .ok_or("expected 403 for primary_accountant")?;
        assert_eq!((e.code.as_str(), e.status), (DENIED, 403));
    }
    Ok(())
}
