//! Installation-scoped plugin list and dependency compatibility projections (`L71b` / `Z237`).
//! Works identically on SQLite3MC and PostgreSQL 19 via `DualDbSqlTx` with zero SQL dialect hacks.

use std::collections::{BTreeMap, HashMap};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlRow};
use serde_json::{Value, json};

use crate::delivery::Result;

#[derive(Debug, Clone)]
struct OrgEntry {
    org_id: String,
    org_title: String,
    installation_id: String,
}

#[derive(Debug, Clone)]
struct DepSpec {
    dependency_id: String,
    title: String,
    required_version: String,
}

#[derive(Debug, Clone)]
struct DeliveryRow {
    org_id: String,
    module_id: String,
    version: String,
    title: String,
    afpkg: Value,
    revoked: bool,
    generation: i64,
    epoch_state: String,
    epoch_reason: String,
    install_status: String,
}

fn is_safe_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=80).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn resolve_installation_id(tenant_id: &str, settings_raw: &str) -> String {
    if let Ok(settings) = serde_json::from_str::<Value>(settings_raw) {
        for key in ["installationId", "installId"] {
            if let Some(val) = settings.get(key).and_then(Value::as_str).map(str::trim)
                && is_safe_id(val)
            {
                return val.to_owned();
            }
        }
    }
    let suffix = tenant_id.strip_prefix("ten_").unwrap_or(tenant_id);
    format!("inst_{suffix}")
}

fn parse_version_parts(raw: &str) -> Option<Vec<u64>> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if stripped.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in stripped.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(seg.parse::<u64>().ok()?);
    }
    Some(parts)
}

fn version_satisfies(available: &str, required: &str) -> bool {
    if let (Some(a), Some(r)) = (
        parse_version_parts(available),
        parse_version_parts(required),
    ) {
        let max_len = a.len().max(r.len());
        for i in 0..max_len {
            let av = a.get(i).copied().unwrap_or(0);
            let rv = r.get(i).copied().unwrap_or(0);
            if av > rv {
                return true;
            }
            if av < rv {
                return false;
            }
        }
        return true;
    }
    available.trim() == required.trim()
}

fn parse_dep_array(arr: Option<&Vec<Value>>) -> Vec<DepSpec> {
    let Some(items) = arr else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(dep_id) = item
            .get("dependencyId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(req_ver) = item
            .get("requiredVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(dep_id);
        out.push(DepSpec {
            dependency_id: dep_id.to_owned(),
            title: title.to_owned(),
            required_version: req_ver.to_owned(),
        });
    }
    out
}

fn extract_dependencies(
    afpkg: &Value,
    current_version: &str,
    requested_version: Option<&str>,
) -> Result<(String, Vec<DepSpec>)> {
    let target = requested_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(current_version);
    if target == current_version {
        return Ok((
            current_version.to_owned(),
            parse_dep_array(afpkg.get("dependencies").and_then(Value::as_array)),
        ));
    }
    if let Some(prev) = afpkg.get("previousVersions").and_then(Value::as_array) {
        for entry in prev {
            if entry.get("version").and_then(Value::as_str).map(str::trim) == Some(target) {
                return Ok((
                    target.to_owned(),
                    parse_dep_array(entry.get("dependencies").and_then(Value::as_array)),
                ));
            }
        }
    }
    if let Some(map) = afpkg
        .get("compatibilityByVersion")
        .and_then(Value::as_object)
        && let Some(entry) = map.get(target)
    {
        return Ok((
            target.to_owned(),
            parse_dep_array(entry.get("dependencies").and_then(Value::as_array)),
        ));
    }
    Err(ProblemDetails::from_code(
        "aifina.reghub.not_found",
        "Requested package version not found in installation catalog",
    )
    .with_status(404))
}

fn parse_delivery_row(r: &SqlRow) -> Result<DeliveryRow> {
    let afpkg_raw = r.text("afpkg").unwrap_or("{}");
    let afpkg: Value = serde_json::from_str(afpkg_raw).unwrap_or_else(|_| json!({}));
    Ok(DeliveryRow {
        org_id: r.text("org_id")?.to_owned(),
        module_id: r.text("module_id")?.to_owned(),
        version: r.text("version")?.to_owned(),
        title: r.text("title")?.to_owned(),
        afpkg,
        revoked: r.oi("revoked_at_ms")?.is_some(),
        generation: r.i("generation")?,
        epoch_state: r.text("state")?.to_owned(),
        epoch_reason: r.text("reason")?.to_owned(),
        install_status: r.text("install_status")?.to_owned(),
    })
}

async fn load_scoped_orgs(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    requested_inst: Option<&str>,
) -> Result<(String, Vec<OrgEntry>)> {
    let rows = db
        .query_rows(
            "SELECT id, name, CAST(settings AS TEXT) AS settings
             FROM core_organization
             WHERE tenant_account_id=$1
             ORDER BY id",
            vec![c.tenant_id.as_str().into()],
        )
        .await?;
    let mut all_orgs = Vec::with_capacity(rows.len());
    let mut caller_inst = None;
    for r in &rows {
        let org_id = r.text("id")?.to_owned();
        let org_title = r.text("name")?.to_owned();
        let settings = r.text("settings").unwrap_or("{}");
        let inst_id = resolve_installation_id(c.tenant_id.as_str(), settings);
        if org_id == c.org_id.as_str() {
            caller_inst = Some(inst_id.clone());
        }
        all_orgs.push(OrgEntry {
            org_id,
            org_title,
            installation_id: inst_id,
        });
    }
    let req_trimmed = requested_inst.map(str::trim).filter(|s| !s.is_empty());
    if let Some(inst) = req_trimmed
        && !is_safe_id(inst)
    {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Invalid installationId",
        )
        .with_status(422));
    }
    let target_inst = req_trimmed
        .map(str::to_owned)
        .or(caller_inst)
        .unwrap_or_else(|| resolve_installation_id(c.tenant_id.as_str(), "{}"));
    let scoped = all_orgs
        .into_iter()
        .filter(|o| o.installation_id == target_inst)
        .collect();
    Ok((target_inst, scoped))
}

async fn load_org_deliveries(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    orgs: &[OrgEntry],
) -> Result<(
    HashMap<String, HashMap<String, String>>,
    BTreeMap<String, DeliveryRow>,
)> {
    let mut active_versions: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut modules: BTreeMap<String, DeliveryRow> = BTreeMap::new();
    for org in orgs {
        let rows = db
            .query_rows(
                "SELECT d.org_id,d.module_id,d.version,d.afpkg,d.revoked_at_ms,e.generation,e.state,e.reason,
                        COALESCE(i.status,'') AS install_status,
                        COALESCE(t.display_name,d.display_name) AS title
                 FROM reghub_delivery d
                 JOIN plg_module_epoch e USING(module_id)
                 LEFT JOIN reghub_org_installation i ON i.org_id=d.org_id AND i.module_id=d.module_id
                 LEFT JOIN axioma_ref_tombstone t ON t.ref_id=d.id AND t.tenant_id=$2
                 WHERE d.org_id=$1
                 ORDER BY d.module_id",
                vec![org.org_id.as_str().into(), c.tenant_id.as_str().into()],
            )
            .await?;
        let versions_map = active_versions.entry(org.org_id.clone()).or_default();
        for r in &rows {
            let d = parse_delivery_row(r)?;
            if !d.revoked
                && d.epoch_state != "SECURITY_REVOKED"
                && d.install_status != "UNINSTALLED"
            {
                versions_map.insert(d.module_id.clone(), d.version.clone());
            }
            modules
                .entry(d.module_id.clone())
                .and_modify(|existing| {
                    if existing.org_id != c.org_id.as_str() && d.org_id == c.org_id.as_str() {
                        *existing = d.clone();
                    }
                })
                .or_insert(d);
        }
    }
    Ok((active_versions, modules))
}

fn build_plugin_json(
    installation_id: &str,
    row: &DeliveryRow,
    orgs: &[OrgEntry],
    active_versions: &HashMap<String, HashMap<String, String>>,
    requested_version: Option<&str>,
) -> Result<Value> {
    let (resolved_version, deps) =
        extract_dependencies(&row.afpkg, &row.version, requested_version)?;
    let source_confirmed = !row.revoked && row.epoch_state != "SECURITY_REVOKED";
    let unavailable_reason = if !source_confirmed {
        "Пакет отключён или отозван"
    } else if row.epoch_state != "ACTIVE" || row.install_status == "PARKED" {
        "Пакет приостановлен и доступен только для чтения"
    } else {
        ""
    };
    let mut companies = Vec::with_capacity(orgs.len());
    let mut incompatible_count = 0usize;
    for org in orgs {
        let versions = active_versions.get(&org.org_id);
        let mut avail: Option<String> = None;
        let mut compatible = row.epoch_reason != "COMPAT_GATE";
        let mut reason: Option<String> = if compatible {
            None
        } else {
            Some("Несовместимая версия зависимости (COMPAT_GATE)".to_owned())
        };
        for dep in &deps {
            let found = versions.and_then(|m| m.get(&dep.dependency_id));
            match found {
                None => {
                    avail = None;
                    compatible = false;
                    reason = Some(format!(
                        "зависимость {} {} не установлена",
                        dep.title, dep.required_version
                    ));
                    break;
                }
                Some(v) if !version_satisfies(v, &dep.required_version) => {
                    avail = Some(v.clone());
                    compatible = false;
                    reason = Some(format!(
                        "доступна только {} {} вместо {}",
                        dep.title, v, dep.required_version
                    ));
                    break;
                }
                Some(v) => {
                    if avail.is_none() {
                        avail = Some(v.clone());
                    }
                }
            }
        }
        if !compatible {
            incompatible_count += 1;
        }
        let mut entry = json!({
            "orgId": org.org_id,
            "orgTitle": org.org_title,
            "availableVersion": avail,
            "compatible": compatible,
        });
        if let Some(r) = reason {
            entry["reason"] = json!(r);
        }
        companies.push(entry);
    }
    let deps_json: Vec<Value> = deps
        .iter()
        .map(|d| {
            json!({
                "dependencyId": d.dependency_id,
                "title": d.title,
                "requiredVersion": d.required_version,
            })
        })
        .collect();
    let overall_compat = incompatible_count == 0 && row.epoch_reason != "COMPAT_GATE";
    Ok(json!({
        "moduleId": row.module_id,
        "version": resolved_version,
        "generation": row.generation,
        "title": row.title,
        "installationId": installation_id,
        "sourceConfirmed": source_confirmed,
        "unavailableReason": unavailable_reason,
        "dependencies": deps_json,
        "affectedCompanies": companies,
        "compatible": overall_compat,
        "incompatibleCount": incompatible_count,
    }))
}

pub(crate) async fn list_instance_plugins(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    p: &Value,
) -> Result<Value> {
    let cursor = p["cursor"].as_str().unwrap_or("").trim();
    let limit = p["limit"].as_i64().unwrap_or(50).clamp(1, 100) as usize;
    let req_inst = p.get("installationId").and_then(Value::as_str);
    let (target_inst, scoped_orgs) = load_scoped_orgs(db, c, req_inst).await?;
    let (active_versions, modules) = load_org_deliveries(db, c, &scoped_orgs).await?;
    let filtered: Vec<&DeliveryRow> = modules
        .values()
        .filter(|m| cursor.is_empty() || m.module_id.as_str() > cursor)
        .collect();
    let has_more = filtered.len() > limit;
    let page = if has_more {
        &filtered[..limit]
    } else {
        &filtered[..]
    };
    let mut items = Vec::with_capacity(page.len());
    let mut next_cursor: Option<String> = None;
    for row in page {
        next_cursor = Some(row.module_id.clone());
        items.push(build_plugin_json(
            &target_inst,
            row,
            &scoped_orgs,
            &active_versions,
            None,
        )?);
    }
    Ok(json!({
        "installationId": target_inst,
        "orgId": c.org_id.as_str(),
        "complete": !has_more,
        "nextCursor": if has_more { json!(next_cursor) } else { Value::Null },
        "items": items,
    }))
}

pub(crate) async fn check_instance_plugin_compat(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    p: &Value,
) -> Result<Value> {
    let module_id = p
        .get("module")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "Missing moduleId")
                .with_status(422)
        })?;
    let req_inst = p.get("installationId").and_then(Value::as_str);
    let req_ver = p.get("version").and_then(Value::as_str);
    let (target_inst, scoped_orgs) = load_scoped_orgs(db, c, req_inst).await?;
    let (active_versions, modules) = load_org_deliveries(db, c, &scoped_orgs).await?;
    let Some(row) = modules.get(module_id) else {
        return Err(ProblemDetails::from_code(
            "aifina.reghub.not_found",
            "Package not found in selected installation",
        )
        .with_status(404));
    };
    let plugin = build_plugin_json(&target_inst, row, &scoped_orgs, &active_versions, req_ver)?;
    Ok(json!({
        "installationId": target_inst,
        "orgId": c.org_id.as_str(),
        "plugin": plugin,
    }))
}
