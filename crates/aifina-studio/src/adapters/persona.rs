//! Renderer-neutral screen and palette resolution against an admitted tenant session.
use crate::{
    axf_compiler::{AxfCompiler, ShellPersona},
    chief_workbench_schema,
};
use aifina_authz::PersonaId;
use aifina_core::{BusinessDate, ProblemDetails, TenantCtx};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde::Serialize;
use serde_json::{Value, json};

/// A built-in navigation destination advertised by the authenticated host.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    role: &'static str,
    screen_key: &'static str,
    title: &'static str,
    nav_sections: &'static [&'static str],
    row_height_px: u16,
}
/// Map a granted role to a renderer destination.
pub fn destination(role: &str) -> Option<Destination> {
    let id = PersonaId::for_navigation(role)?;
    let spec = id.spec();
    let (screen_key, title) = match id {
        PersonaId::Owner => (ShellPersona::Owner.form_key(), "Owner Cockpit"),
        PersonaId::ChiefAccountant => (
            ShellPersona::ChiefAccountant.form_key(),
            "Chief Accountant Workbench",
        ),
        _ => (id.as_str(), spec.title),
    };
    Some(Destination {
        role: id.as_str(),
        screen_key,
        title,
        nav_sections: spec.nav_sections,
        row_height_px: spec.density.row_height_px(),
    })
}

/// Canonicalizable response containing only data authorized for the current screen.
#[derive(Serialize)]
#[serde(transparent)]
pub struct PersonaPage(Value);

/// Resolve only the requested screen or search within the active role.
pub async fn resolve(
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    key: &str,
    term: &str,
    day: BusinessDate,
    permits: impl Fn(&str) -> bool,
) -> Result<PersonaPage, ProblemDetails> {
    let denied = || {
        ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "Unavailable persona screen",
        )
        .with_status(403)
    };
    use crate::personas::copilot_schemas;
    let copilot = match key {
        "analytics.month_close_copilot" => Some((
            "ledger.entry.read",
            copilot_schemas::month_close_copilot as fn(_) -> _,
            3,
        )),
        "analytics.cfo_whatif" => Some((
            "report.mgmt.read",
            copilot_schemas::cfo_whatif as fn(_) -> _,
            4,
        )),
        _ => None,
    };
    if let Some((ability, build, revision)) = copilot {
        if !permits(ability) {
            return Err(denied());
        }
        let bytes: Vec<u8> = build(aifina_core::CustomRecordId::from_parts(1, 0, revision))?;
        let schema: Value = serde_json::from_slice(&bytes).map_err(|e| {
            ProblemDetails::from_code("aifina.studio.invalid_schema", e.to_string())
        })?;
        return Ok(PersonaPage(schema));
    }
    let local = ctx.active_role_id == "standalone_owner";
    let is_palette = key == "studio.palette";
    let screen = if matches!(key, "studio.palette" | "studio.journal") {
        "studio.chief_workbench"
    } else {
        key
    };
    let local_allowed =
        local && matches!(screen, "studio.owner_cockpit" | "studio.chief_workbench");
    let palette_allowed = is_palette
        && destination(&ctx.active_role_id).is_some_and(|d| {
            matches!(
                d.screen_key,
                "studio.chief_workbench" | "primary_accountant"
            )
        });
    if !local_allowed
        && !palette_allowed
        && !destination(&ctx.active_role_id).is_some_and(|d| d.screen_key == screen)
    {
        return Err(denied());
    }
    if let Some(d) = destination(key).filter(|d| d.screen_key == key) {
        if matches!(key, "org_admin" | "instance_admin") {
            return admin_section_page(&d, ctx, &permits);
        }
        if key == "primary_accountant" {
            return primary_accountant_page(query, ctx, &d, term, &permits).await;
        }
        return section_page(&d);
    }
    let read_page = async |view: &str, filters: Value| {
        query
            .execute(
                ctx,
                QueryRequest {
                    view_key: view.into(),
                    filters,
                    cursor: None,
                    limit: 3,
                },
            )
            .await
    };
    let read = async |view: &str, filters: Value| {
        Ok::<_, ProblemDetails>(read_page(view, filters).await?.data)
    };
    let payload = match key {
        "studio.owner_cockpit"
            if permits("treasury.calendar.read") && permits("report.mgmt.read") =>
        {
            let has_tax_read = permits("tax.register.read");
            let mut screen = read(
                key,
                json!({"asOfDay":day,"confirmation":permits("bank.draft.push_signed")}),
            )
            .await?;
            if !has_tax_read {
                strip_owner_tax_block(&mut screen);
            }
            Ok(json!({
                "screen": screen,
                "orgId": ctx.org_id,
                "permissionsVersion": format!("p{}", ctx.policy_epoch),
                "taxRegisterAllowed": has_tax_read,
                "navigation": {
                    "screenId": "aifina.owner.cockpit",
                    "routeKey": "cockpit",
                    "primary": {
                        "actionId": "open_risk",
                        "label": "Показать причину",
                        "scope": "view_or_prepare",
                    },
                    "whenEmpty": "Проверить источники данных",
                },
            }))
        }
        "studio.journal" if permits("ledger.entry.read") => {
            let mut page = read("docs.workbench.journal", json!({"id":term})).await?;
            match read("docs.workbench.journal_group", json!({"id":term})).await {
                Ok(group) => {
                    if let (Some(obj), Some(g_obj)) = (page.as_object_mut(), group.as_object()) {
                        if let Some(entries) = g_obj.get("entries") {
                            obj.insert("entries".into(), entries.clone());
                        }
                        if let Some(chain) = g_obj.get("chain") {
                            obj.insert("chain".into(), chain.clone());
                        }
                        if let Some(pg) = g_obj.get("postingGroupId").filter(|v| !v.is_null()) {
                            obj.insert("postingGroupId".into(), pg.clone());
                        }
                        if obj.get("journalEntryId").is_none_or(Value::is_null)
                            && let Some(eid) = g_obj.get("journalEntryId").filter(|v| !v.is_null())
                        {
                            obj.insert("journalEntryId".into(), eid.clone());
                        }
                        if let Some(org) = g_obj.get("orgId") {
                            obj.insert("orgId".into(), org.clone());
                        }
                    }
                }
                Err(e) if matches!(e.status, 401 | 403) => return Err(e),
                Err(_) => {}
            }
            let mut source_attached = false;
            if page["journalEntryId"].is_string() && permits("doc.primary.read") {
                match read("docs.workbench.posted_snapshot", json!({"id":term})).await {
                    Ok(snapshot) => {
                        if let Some(obj) = page.as_object_mut() {
                            obj.insert("draft".into(), snapshot);
                            source_attached = true;
                        }
                    }
                    Err(e) if matches!(e.status, 401 | 403) => return Err(e),
                    Err(_) => {}
                }
            }
            if !source_attached && let Some(obj) = page.as_object_mut() {
                obj.insert("sourceDenied".into(), json!(true));
            }
            Ok(page)
        }
        "studio.palette" if permits("doc.primary.read") => {
            read("docs.workbench.search", json!({"id":term})).await
        }
        "studio.chief_workbench" if permits("doc.primary.read") => {
            let post = permits("doc.primary.post");
            let can_create_draft = permits("doc.primary.draft");
            let mgmt = permits("report.mgmt.read");
            let rsbu = permits("report.statutory.read");
            let drafts_page = read_page("docs.workbench.drafts", json!({"id":term})).await?;
            let next_cursor = drafts_page.next_cursor;
            let mut drafts = drafts_page.data;
            let queue_count = drafts.get("queueCount").and_then(Value::as_u64);
            let queue_complete = drafts.get("queueComplete").and_then(Value::as_bool);
            let queue_empty_confirmed = drafts.get("queueEmptyConfirmed").and_then(Value::as_bool);
            if let Some(items) = drafts["items"].as_array_mut() {
                for draft in items {
                    for (allowed, view, node) in [
                        (rsbu, "studio.posting_preview.rsbu", "rsbu_preview"),
                        (mgmt, "studio.posting_preview.mgmt", "mgmt_preview"),
                    ] {
                        if allowed {
                            draft[node] =
                                read(view, json!({"id":draft["id"]})).await?["items"].take();
                        }
                    }
                }
            }
            let choices = if post && permits("inventory.stock.read") {
                read("docs.workbench.dimensions", json!({})).await?["items"].clone()
            } else {
                json!([])
            };
            let compiler = AxfCompiler {
                persona: ShellPersona::ChiefAccountant,
                eligible: &|_| true,
                in_budget: &|_| true,
                pdp: &|id| match id {
                    "post_primary" => post,
                    "mgmt_preview" => mgmt,
                    "rsbu_preview" => rsbu,
                    _ => true,
                },
            };
            let mut page = json!({
                "screen": chief_workbench_schema(&compiler)?,
                "drafts": drafts["items"],
                "dimensions": choices,
                "orgId": ctx.org_id,
                "permissionsVersion": format!("p{}", ctx.policy_epoch),
                "canCreateDraft": can_create_draft,
                "navigation": {
                    "screenId": "aifina.chief_accountant.primary_docs",
                    "routeKey": "primary_docs",
                    "primary": {
                        "actionId": "new_receipt",
                        "label": "Создать поступление",
                        "scope": "view_or_prepare",
                    },
                    "whenEmpty": "Создать первый документ",
                },
                "sectionEndpoints": {
                    "assets_stock": "/api/v1/assets/explain-balance",
                    "stocktakes": "/api/v1/inventory/stocktakes",
                },
            });
            // Forward queue completeness and continuation cursor strictly from the store query.
            if let Some(obj) = page.as_object_mut() {
                if let Some(cursor) = next_cursor {
                    obj.insert("nextCursor".into(), json!(cursor));
                }
                if let Some(count) = queue_count {
                    obj.insert("queueCount".into(), json!(count));
                }
                if let Some(complete) = queue_complete {
                    obj.insert("queueComplete".into(), json!(complete));
                }
                if let Some(empty) = queue_empty_confirmed {
                    obj.insert("queueEmptyConfirmed".into(), json!(empty));
                }
            }
            Ok(page)
        }
        _ => Err(denied()),
    }?;
    Ok(PersonaPage(payload))
}

impl PersonaPage {
    /// Apply the host's active lexical profile to the resolved document.
    pub fn check_ux(&self, role: &str, words: &[String]) -> Result<(), ProblemDetails> {
        let d = destination(role).ok_or_else(|| crate::domain::invalid("unknown persona"))?;
        super::ux::validate(
            &self.0["screen"]["document"]["schemaJson"],
            d.nav_sections,
            d.role == "owner",
            words,
        )
    }
}

fn strip_owner_tax_block(screen: &mut Value) {
    if let Some(bindings) = screen.get_mut("bindings").and_then(Value::as_object_mut) {
        bindings.remove("tax_reserve");
    }
    if let Some(children) = screen
        .pointer_mut("/document/schemaJson/root/children")
        .and_then(Value::as_array_mut)
    {
        for section in children {
            if let Some(cards) = section.get_mut("children").and_then(Value::as_array_mut) {
                cards.retain(|card| {
                    card.get("id").and_then(Value::as_str) != Some("tax_reserve_card")
                });
            }
        }
    }
}

fn admin_section_ability(role: &str, section: &str) -> Option<&'static str> {
    match (role, section) {
        ("org_admin", "roles") | ("instance_admin", "roles") => Some("authz.role.read"),
        ("org_admin", "plugins") | ("instance_admin", "plugins") => Some("plugin.catalog.read"),
        ("org_admin", "studio") => Some("studio.package.read"),
        ("org_admin", "org_settings") => Some("org.profile.read"),
        ("instance_admin", "licensing") | ("instance_admin", "system") => Some("lic.envelope.read"),
        _ => None,
    }
}

fn admin_section_page(
    d: &Destination,
    ctx: &TenantCtx,
    permits: &impl Fn(&str) -> bool,
) -> Result<PersonaPage, ProblemDetails> {
    let permitted: Vec<&'static str> = d
        .nav_sections
        .iter()
        .copied()
        .filter(|sec| admin_section_ability(d.role, sec).is_some_and(permits))
        .collect();
    if permitted.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "No permitted administrative sections for active assignment",
        )
        .with_status(403));
    }
    let scope_kind = if d.role == "instance_admin" {
        "instance"
    } else {
        "org"
    };
    let sections: Vec<_> = permitted
        .iter()
        .map(|name| {
            json!({
                "component": "AfSection",
                "id": name,
                "title": name,
                "children": [{
                    "component": "AfField",
                    "id": format!("{name}_state"),
                    "fieldKind": "text",
                    "readOnly": true,
                    "label": format!("{scope_kind}:{name}"),
                }]
            })
        })
        .collect();
    let mut section_endpoints = serde_json::Map::new();
    for name in &permitted {
        let endpoint = match *name {
            "roles" => "/api/v1/roles",
            "plugins" => "/api/v1/plugins",
            "studio" => "/api/v1/studio/sandboxes",
            _ => continue,
        };
        section_endpoints.insert((*name).to_owned(), json!(endpoint));
    }
    let schema = json!({
        "schemaVersion": "aifina.ui/v2",
        "schemaId": d.screen_key,
        "title": d.title,
        "root": {
            "component": "AfPage",
            "id": "page_root",
            "children": sections,
        }
    });
    super::ux::validate(&schema, d.nav_sections, false, &[])?;
    let document = aifina_ports::UiSchemaDocument {
        form_key: d.screen_key.into(),
        version: 1,
        schema_sha256: aifina_core::jcs_sha256_hex(&schema).map_err(crate::domain::invalid)?,
        schema_json: schema,
    };
    crate::domain::catalog_guard::CatalogGuard::from_schema()
        .map_err(|e| crate::domain::invalid(format!("{e:?}")))?
        .validate_renderer_document(&document)?;
    Ok(PersonaPage(json!({
        "screen": { "document": document },
        "scope": {
            "scopeKind": scope_kind,
            "orgId": if scope_kind == "org" { ctx.org_id.as_str() } else { "" },
            "role": d.role,
            "permittedSections": permitted,
            "sectionEndpoints": section_endpoints,
            "financialData": false,
            "permissionsVersion": format!("p{}", ctx.policy_epoch),
        }
    })))
}

fn primary_accountant_section_endpoints() -> Value {
    json!({
        "edo": "/api/v1/edo/history",
        "bank_statements": "/api/v2/bank/statements/capabilities",
        "parties": "/api/v1/org/parties",
        "recon": "/api/v1/bank/statements/movements",
        "handoff": "/api/v1/docs/primary/{docId}/handoff",
    })
}

async fn primary_accountant_page(
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    d: &Destination,
    term: &str,
    permits: &impl Fn(&str) -> bool,
) -> Result<PersonaPage, ProblemDetails> {
    if !permits("doc.primary.read") {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "Unavailable persona screen",
        )
        .with_status(403));
    }
    let can_create_draft = permits("doc.primary.draft");
    let drafts_page = query
        .execute(
            ctx,
            QueryRequest {
                view_key: "docs.workbench.drafts".into(),
                filters: json!({ "id": term }),
                cursor: None,
                limit: 3,
            },
        )
        .await?;
    let next_cursor = drafts_page.next_cursor;
    let drafts = drafts_page.data;
    let queue_count = drafts.get("queueCount").and_then(Value::as_u64);
    let queue_complete = drafts.get("queueComplete").and_then(Value::as_bool);
    let queue_empty_confirmed = drafts.get("queueEmptyConfirmed").and_then(Value::as_bool);
    let choices = if can_create_draft && permits("inventory.stock.read") {
        query
            .execute(
                ctx,
                QueryRequest {
                    view_key: "docs.workbench.dimensions".into(),
                    filters: json!({}),
                    cursor: None,
                    limit: 3,
                },
            )
            .await?
            .data["items"]
            .clone()
    } else {
        json!([])
    };
    let compiler = AxfCompiler {
        persona: ShellPersona::ChiefAccountant,
        eligible: &|_| true,
        in_budget: &|_| true,
        // Read/prepare route only: no posting toolbar or GL preview reads on L37a.
        pdp: &|id| !matches!(id, "post_primary" | "mgmt_preview" | "rsbu_preview"),
    };
    let mut screen = serde_json::to_value(chief_workbench_schema(&compiler)?)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.invalid_schema", e.to_string()))?;
    if let Some(schema) = screen.pointer_mut("/document/schemaJson") {
        if let Some(obj) = schema.as_object_mut() {
            obj.insert("schemaId".into(), json!(d.screen_key));
            obj.insert("title".into(), json!(d.title));
        }
        super::ux::validate(schema, d.nav_sections, false, &[])?;
        let sha = aifina_core::jcs_sha256_hex(schema).map_err(crate::domain::invalid)?;
        let doc_val = aifina_ports::UiSchemaDocument {
            form_key: d.screen_key.into(),
            version: 1,
            schema_sha256: sha,
            schema_json: schema.clone(),
        };
        crate::domain::catalog_guard::CatalogGuard::from_schema()
            .map_err(|e| crate::domain::invalid(format!("{e:?}")))?
            .validate_renderer_document(&doc_val)?;
        screen["document"] = serde_json::to_value(doc_val).map_err(|e| {
            ProblemDetails::from_code("aifina.studio.invalid_schema", e.to_string())
        })?;
    }
    let mut page = json!({
        "screen": screen,
        "drafts": drafts["items"],
        "dimensions": choices,
        "orgId": ctx.org_id,
        "permissionsVersion": format!("p{}", ctx.policy_epoch),
        "canCreateDraft": can_create_draft,
        "navigation": {
            "screenId": "aifina.primary_accountant.primary_docs",
            "routeKey": "primary_docs",
            "content": "Входящие, исходящие, мои черновики",
            "primary": {
                "actionId": "new_receipt",
                "label": "Создать поступление",
                "scope": "view_or_prepare",
            },
            "whenEmpty": "Ввести первый документ",
        },
        "sectionEndpoints": primary_accountant_section_endpoints(),
    });
    if let Some(obj) = page.as_object_mut() {
        if let Some(cursor) = next_cursor {
            obj.insert("nextCursor".into(), json!(cursor));
        }
        if let Some(count) = queue_count {
            obj.insert("queueCount".into(), json!(count));
        }
        if let Some(complete) = queue_complete {
            obj.insert("queueComplete".into(), json!(complete));
        }
        if let Some(empty) = queue_empty_confirmed {
            obj.insert("queueEmptyConfirmed".into(), json!(empty));
        }
    }
    Ok(PersonaPage(page))
}

pub(super) fn section_page(d: &Destination) -> Result<PersonaPage, ProblemDetails> {
    let key = d.screen_key;
    let sections: Vec<_> = d
            .nav_sections
            .iter()
            .map(|name| json!({"component":"AfSection","id":name,"title":name,"children":[{"component":"AfField","id":format!("{name}_state"),"fieldKind":"text","readOnly":true,"label":d.title}]}))
            .collect();
    let schema = json!({"schemaVersion":"aifina.ui/v2","schemaId":key,"title":d.title,
            "root":{"component":"AfPage","id":"page_root","children":sections}});
    super::ux::validate(&schema, d.nav_sections, false, &[])?;
    let document = aifina_ports::UiSchemaDocument {
        form_key: key.into(),
        version: 1,
        schema_sha256: aifina_core::jcs_sha256_hex(&schema).map_err(crate::domain::invalid)?,
        schema_json: schema,
    };
    crate::domain::catalog_guard::CatalogGuard::from_schema()
        .map_err(|e| crate::domain::invalid(format!("{e:?}")))?
        .validate_renderer_document(&document)?;
    let section_endpoints = match d.role {
        "primary_accountant" => primary_accountant_section_endpoints(),
        "bank_treasury_operator" => json!({
            "statements": "/api/v2/bank/statements/capabilities",
            "payment_drafts": "/api/v1/bank/payment-orders",
            "calendar": "/api/v1/treasury/calendar",
            "requests": "/api/v1/treasury/approval-queue",
        }),
        "warehouse_marketplace" => json!({
            "stock": "/api/v1/inventory/balances",
            "movements": "/api/v1/inventory/lots/{lotId}/moves",
            "stocktakes": "/api/v1/inventory/stocktakes",
            "sellers": "/api/v1/metadata/views/sellers.report.list",
        }),
        "hr_payroll" => json!({
            "pii_cards": "/api/v1/hr/employees",
            "open_employee": "/api/v1/hr/employees/{employeeId}",
            "export_employees": "/api/v1/hr/employees/export/xlsx",
        }),
        _ => json!({}),
    };
    Ok(PersonaPage(json!({
        "screen": {"document": document},
        "sectionEndpoints": section_endpoints,
    })))
}
