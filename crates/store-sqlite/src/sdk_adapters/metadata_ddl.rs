//! Metadata-to-DDL auto-promotion, revision recovery tracking, studio search indexing, and
//! persistent dynamic object CRUD for SQLite 3.54 `STRICT` databases.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_sdk_metadata::{MetadataBundle, SchemaChange, plan_evolution};
use erp_sdk_schema_gen::{
    compile_evolution_plan, compile_metadata_to_tables, physical_table_name, validate_sql_ident,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::standalone_db_opener::{SqliteLifecycleHost, SqliteOpenError};

/// Idempotent SQLite 3.54 `STRICT` tables for metadata promotion revisions, studio search index,
/// and optimistic catalog versions.
pub const SDK_METADATA_DDL_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sdk_metadata_revisions (
    revision_id INTEGER PRIMARY KEY AUTOINCREMENT,
    digest_sha256 TEXT NOT NULL,
    bundle_json TEXT NOT NULL,
    status TEXT NOT NULL,
    error_detail TEXT,
    applied_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_studio_search_index (
    org_id TEXT NOT NULL,
    object_key TEXT NOT NULL,
    record_id TEXT NOT NULL,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    search_text TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, object_key, record_id)
) STRICT;

CREATE TABLE IF NOT EXISTS sdk_object_versions (
    org_id TEXT NOT NULL,
    object_key TEXT NOT NULL,
    record_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    PRIMARY KEY (org_id, object_key, record_id)
) STRICT;
"#;

/// Outcome receipt returned by metadata promotion (`MetadataBundle` → Dual-DB DDL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoteMetadataReceipt {
    /// Whether DDL was applied (`"applied"`), skipped as up-to-date (`"noop"`), or failed.
    pub status: String,
    /// Assigned revision identifier (when recorded).
    pub revision_id: Option<i64>,
    /// Deterministic SHA-256 hex digest of the canonical metadata bundle JSON.
    pub digest_sha256: String,
    /// Number of physical tables created or verified.
    pub tables_created: usize,
    /// Number of columns added via expand-only `ALTER TABLE`.
    pub columns_added: usize,
    /// Total compiled migration steps applied.
    pub steps_applied: usize,
}

/// Persistent dynamic object record returned by universal SDK CRUD endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicObjectRecord {
    /// Unique record identifier.
    pub id: String,
    /// Metadata object key (catalog or document key).
    pub object_key: String,
    /// Object category (`"catalog"` or `"document"`).
    pub kind: String,
    /// Optional short code or document number.
    pub code: String,
    /// Display title.
    pub title: String,
    /// Optional parent entry identifier (hierarchical catalogs).
    pub parent_id: Option<String>,
    /// Optional owner entry identifier (subordinate catalogs).
    pub owner_id: Option<String>,
    /// Workflow status for documents (`"draft"`, `"posted"`, `"reversed"`).
    pub status: Option<String>,
    /// Optimistic concurrency version.
    pub version: u64,
    /// Dynamic attribute map including `ExtensionPatch` fields.
    pub fields: BTreeMap<String, Value>,
    /// Tabular section rows (documents).
    #[serde(default)]
    pub lines: Vec<Value>,
}

/// Computes canonical SHA-256 digest of a [`MetadataBundle`].
pub fn bundle_digest_sha256(bundle: &MetadataBundle) -> Result<(String, String), ProblemDetails> {
    let raw = aifina_core::canonicalize_jcs_string(bundle).map_err(|e| {
        ProblemDetails::from_code("aifina.metadata.invalid", e.to_string()).with_status(422)
    })?;
    let mut h = Sha256::new();
    h.update(raw.as_bytes());
    Ok((hex::encode(h.finalize()), raw))
}

fn db_err(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.sqlite_error", msg.into()).with_status(500)
}

fn open_err(e: SqliteOpenError) -> ProblemDetails {
    db_err(e.to_string())
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn migration_required(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.schema.migration_required", detail.into()).with_status(503)
}

/// Checks whether `table_name` exists in `sqlite_master`.
fn sqlite_table_exists(conn: &rusqlite::Connection, table_name: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        params![table_name],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .map_err(|e| e.to_string())
}

/// Checks whether `column_name` exists on SQLite table `table_name` via `PRAGMA table_info`.
fn sqlite_column_exists(
    conn: &rusqlite::Connection,
    table_name: &str,
    column_name: &str,
) -> Result<bool, String> {
    validate_sql_ident(table_name).map_err(|e| e.to_string())?;
    let sql = format!("PRAGMA table_info({table_name})");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| e.to_string())?;
    for row in rows {
        if row.map_err(|e| e.to_string())? == column_name {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Extracts `(table, column)` from an `ALTER TABLE <table> ADD COLUMN <col> ...` statement.
fn parse_sqlite_add_column(sql: &str) -> Option<(String, String)> {
    let trimmed = sql.trim();
    let rest = trimmed.strip_prefix("ALTER TABLE ")?;
    let mut parts = rest.split_whitespace();
    let table = parts.next()?.to_owned();
    if !parts.next()?.eq_ignore_ascii_case("ADD") {
        return None;
    }
    if !parts.next()?.eq_ignore_ascii_case("COLUMN") {
        return None;
    }
    let col = parts.next()?.to_owned();
    Some((table, col))
}

/// Promotes `target` [`MetadataBundle`] onto the SQLite 3.54 `STRICT` database using
/// [`erp_sdk_schema_gen::compile_evolution_plan`] + `compile_metadata_to_tables`.
///
/// When `enable_migrations` is `false`, refuses to run DDL and returns `503`
/// `aifina.schema.migration_required` if any table or migration step is missing.
pub async fn promote_metadata_bundle(
    host: &SqliteLifecycleHost,
    target: &MetadataBundle,
    enable_migrations: bool,
) -> Result<PromoteMetadataReceipt, ProblemDetails> {
    host.exec_init_batch_sync(SDK_METADATA_DDL_SCHEMA_SQL)
        .map_err(open_err)?;

    let (digest_sha256, bundle_json) = bundle_digest_sha256(target)?;
    let target_tables = compile_metadata_to_tables(target).map_err(|e| {
        ProblemDetails::from_code("aifina.metadata.ddl_compile_failed", e.to_string())
            .with_status(422)
    })?;

    let prev_opt: Option<(String, String)> = host
        .with_reader(|conn| {
            conn.query_row(
                "SELECT digest_sha256, bundle_json FROM sdk_metadata_revisions
                 WHERE status = 'applied' ORDER BY revision_id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))
        })
        .await
        .map_err(open_err)?;

    let prev_bundle: MetadataBundle = match &prev_opt {
        Some((_, raw)) => serde_json::from_str(raw).map_err(|e| db_err(e.to_string()))?,
        None => MetadataBundle::default(),
    };

    let plan = plan_evolution(&prev_bundle, target, false).map_err(|e| {
        ProblemDetails::from_code("aifina.metadata.evolution_invalid", e.detail).with_status(422)
    })?;
    let mut steps = compile_evolution_plan(&plan).map_err(|e| {
        ProblemDetails::from_code("aifina.metadata.evolution_forbidden", e.to_string())
            .with_status(422)
    })?;

    // Also include tabular section tables for brand-new documents (AddEntity emits header only).
    for change in &plan.diff.changes {
        if let SchemaChange::AddEntity { entity_key, .. } = change {
            let prefix = format!("{entity_key}.");
            for tbl in &target_tables {
                if tbl.entity_key.starts_with(&prefix) {
                    let sq = tbl.render_sqlite_strict_sql().map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.metadata.ddl_compile_failed",
                            e.to_string(),
                        )
                        .with_status(422)
                    })?;
                    steps.push(erp_sdk_schema_gen::SqlMigrationStep {
                        description: format!("create tabular section `{}`", tbl.entity_key),
                        pg_sql: String::new(),
                        sqlite_sql: sq,
                    });
                }
            }
        }
    }

    let missing_tables = {
        let names: Vec<String> = target_tables
            .iter()
            .map(|t| t.physical_name.clone())
            .collect();
        host.with_reader(move |conn| {
            let mut missing = Vec::new();
            for n in &names {
                if !sqlite_table_exists(conn, n).map_err(SqliteOpenError::Backend)? {
                    missing.push(n.clone());
                }
            }
            Ok(missing)
        })
        .await
        .map_err(open_err)?
    };

    if steps.is_empty() && missing_tables.is_empty() {
        return Ok(PromoteMetadataReceipt {
            status: "noop".to_owned(),
            revision_id: None,
            digest_sha256,
            tables_created: 0,
            columns_added: 0,
            steps_applied: 0,
        });
    }

    if !enable_migrations {
        return Err(migration_required(format!(
            "schema migration required ({} step(s), missing tables: {})",
            steps.len(),
            missing_tables.join(", ")
        )));
    }

    // Record pending revision so crashes/failures stay observable for recovery.
    let ts = now_ms();
    let d_ins = digest_sha256.clone();
    let b_ins = bundle_json.clone();
    let rev_id: i64 = host
        .with_writer_connection(move |conn| {
            conn.execute(
                "INSERT INTO sdk_metadata_revisions (digest_sha256, bundle_json, status, error_detail, applied_at_ms)
                 VALUES (?1, ?2, 'pending', NULL, ?3)",
                params![d_ins, b_ins, ts],
            )
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            Ok(conn.last_insert_rowid())
        })
        .await
        .map_err(open_err)?;

    // Ensure every target table DDL is emitted if missing (covers first-time recovery).
    let mut extra_table_sql = Vec::new();
    for tbl in &target_tables {
        if missing_tables.contains(&tbl.physical_name) {
            extra_table_sql.push(tbl.render_sqlite_strict_sql().map_err(|e| {
                ProblemDetails::from_code("aifina.metadata.ddl_compile_failed", e.to_string())
                    .with_status(422)
            })?);
        }
    }

    // Also inspect all existing table columns for ExtensionPatch fields.
    let mut patch_adds: Vec<(String, String, String)> = Vec::new();
    for tbl in &target_tables {
        for col in &tbl.columns {
            patch_adds.push((
                tbl.physical_name.clone(),
                col.name.clone(),
                col.sqlite_type.clone(),
            ));
        }
    }

    let step_sqls: Vec<(String, String)> = steps
        .iter()
        .map(|s| (s.description.clone(), s.sqlite_sql.clone()))
        .collect();

    let apply_res = host
        .with_writer_connection(move |conn| {
            conn.execute_batch("BEGIN IMMEDIATE;")
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let run = (|| -> Result<(usize, usize, usize), String> {
                let mut tables_created = 0usize;
                let mut columns_added = 0usize;
                let mut steps_applied = 0usize;

                for sql in &extra_table_sql {
                    conn.execute_batch(sql).map_err(|e| e.to_string())?;
                    tables_created += 1;
                    steps_applied += 1;
                }
                for (desc, sql) in &step_sqls {
                    if let Some((table, col)) = parse_sqlite_add_column(sql) {
                        if !sqlite_table_exists(conn, &table)? {
                            continue;
                        }
                        if sqlite_column_exists(conn, &table, &col)? {
                            continue;
                        }
                        conn.execute_batch(sql).map_err(|e| format!("{desc}: {e}"))?;
                        columns_added += 1;
                        steps_applied += 1;
                    } else if !sql.trim().is_empty() {
                        conn.execute_batch(sql).map_err(|e| format!("{desc}: {e}"))?;
                        if desc.starts_with("create ") {
                            tables_created += 1;
                        }
                        steps_applied += 1;
                    }
                }
                // Ensure extension columns exist even when base entity was created earlier.
                for (table, col, sq_type) in &patch_adds {
                    if sqlite_table_exists(conn, table)? && !sqlite_column_exists(conn, table, col)?
                    {
                        let def = match sq_type.as_str() {
                            "INTEGER" => "0",
                            "BLOB" => "X''",
                            _ => "''",
                        };
                        let alter =
                            format!("ALTER TABLE {table} ADD COLUMN {col} {sq_type} DEFAULT {def};");
                        conn.execute_batch(&alter).map_err(|e| e.to_string())?;
                        columns_added += 1;
                        steps_applied += 1;
                    }
                }
                conn.execute(
                    "UPDATE sdk_metadata_revisions SET status = 'applied', applied_at_ms = ?1 WHERE revision_id = ?2",
                    params![now_ms(), rev_id],
                )
                .map_err(|e| e.to_string())?;
                Ok((tables_created, columns_added, steps_applied))
            })();

            match run {
                Ok(counts) => {
                    conn.execute_batch("COMMIT;")
                        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                    Ok(counts)
                }
                Err(err) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    let _ = conn.execute(
                        "UPDATE sdk_metadata_revisions SET status = 'failed', error_detail = ?1 WHERE revision_id = ?2",
                        params![err, rev_id],
                    );
                    Err(SqliteOpenError::Backend(err))
                }
            }
        })
        .await;

    let (tables_created, columns_added, steps_applied) = apply_res.map_err(|e| {
        ProblemDetails::from_code("aifina.metadata.ddl_apply_failed", e.to_string())
            .with_status(500)
    })?;

    Ok(PromoteMetadataReceipt {
        status: "applied".to_owned(),
        revision_id: Some(rev_id),
        digest_sha256,
        tables_created,
        columns_added,
        steps_applied,
    })
}

/// Returns physical table name for a logical entity key (reusing Layer 1 naming).
#[must_use]
pub fn entity_physical_table(entity_key: &str) -> String {
    physical_table_name(entity_key)
}

/// Inserts a new dynamic catalog or document record with studio search indexing.
pub async fn sdk_object_create(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    object_key: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    let oid = ctx.org_id.as_str().to_owned();
    let obj_key = object_key.to_owned();
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                if is_document {
                    aifina_core::DocumentId::generate().to_string()
                } else {
                    aifina_sdk_domain::ids::CatalogEntryId::generate().to_string()
                }
            },
            str::to_owned,
        );
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let title = payload
        .get("title")
        .or_else(|| payload.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(&code)
        .to_owned();
    let parent_id = payload
        .get("parentId")
        .or_else(|| payload.get("parent_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let owner_id = payload
        .get("ownerId")
        .or_else(|| payload.get("owner_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let fields: BTreeMap<String, Value> = payload
        .get("fields")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let lines: Vec<Value> = payload
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let economic_date = payload
        .get("economicDate")
        .or_else(|| payload.get("economic_date"))
        .and_then(Value::as_str)
        .unwrap_or("2026-01-01")
        .to_owned();
    let currency = payload
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("RUB")
        .to_owned();
    let total_minor = payload
        .get("totalMinor")
        .or_else(|| payload.get("total_minor"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let party_id = payload
        .get("partyId")
        .or_else(|| payload.get("party_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let fields_json = serde_json::to_string(&fields).map_err(|e| db_err(e.to_string()))?;
    let lines_json = serde_json::to_string(&lines).map_err(|e| db_err(e.to_string()))?;
    let search_text = format!("{code} {title} {fields_json}").to_lowercase();
    let ts = now_ms();

    let id_c = id.clone();
    let obj_c = obj_key.clone();
    let code_c = code.clone();
    let title_c = title.clone();
    let parent_c = parent_id.clone();
    let owner_c = owner_id.clone();
    host.with_writer_connection(move |conn| {
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
        let res = (|| -> Result<(), String> {
            if is_document {
                conn.execute(
                    "INSERT INTO sdk_documents (
                        org_id, document_id, doc_kind, status, economic_date, party_id,
                        currency, total_minor, required_capability, version, header_json, lines_json
                     ) VALUES (?1, ?2, ?3, 'draft', ?4, ?5, ?6, ?7, NULL, 1, ?8, ?9)",
                    params![
                        oid,
                        id_c,
                        obj_c,
                        economic_date,
                        party_id,
                        currency,
                        total_minor,
                        fields_json,
                        lines_json
                    ],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "INSERT INTO sdk_custom_catalogs (
                        org_id, catalog_key, entry_id, code, title, parent_id, owner_id,
                        is_folder, fields_json, active
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, 1)",
                    params![
                        oid,
                        obj_c,
                        id_c,
                        code_c,
                        title_c,
                        parent_c,
                        owner_c,
                        fields_json
                    ],
                )
                .map_err(|e| e.to_string())?;
            }
            conn.execute(
                "INSERT INTO sdk_object_versions (org_id, object_key, record_id, version)
                 VALUES (?1, ?2, ?3, 1)
                 ON CONFLICT (org_id, object_key, record_id) DO UPDATE SET version = 1",
                params![oid, obj_c, id_c],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO sdk_studio_search_index (org_id, object_key, record_id, code, title, search_text, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (org_id, object_key, record_id) DO UPDATE SET
                   code = excluded.code, title = excluded.title,
                   search_text = excluded.search_text, updated_at_ms = excluded.updated_at_ms",
                params![oid, obj_c, id_c, code_c, title_c, search_text, ts],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })();
        match res {
            Ok(()) => conn
                .execute_batch("COMMIT;")
                .map_err(|e| SqliteOpenError::Backend(e.to_string())),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(SqliteOpenError::Backend(e))
            }
        }
    })
    .await
    .map_err(open_err)?;

    Ok(DynamicObjectRecord {
        id,
        object_key: obj_key,
        kind: if is_document { "document" } else { "catalog" }.to_owned(),
        code,
        title,
        parent_id,
        owner_id,
        status: is_document.then(|| "draft".to_owned()),
        version: 1,
        fields,
        lines,
    })
}

/// Fetches a single dynamic catalog or document record for the caller's org.
pub async fn sdk_object_get(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    object_key: &str,
    record_id: &str,
    is_document: bool,
) -> Result<Option<DynamicObjectRecord>, ProblemDetails> {
    let oid = ctx.org_id.as_str().to_owned();
    let obj_key = object_key.to_owned();
    let rid = record_id.to_owned();
    if is_document {
        type DocRow = (String, String, String, i64, String, String);
        let row: Option<DocRow> = host
            .with_reader(move |conn| {
                conn.query_row(
                    "SELECT document_id, status, economic_date, version, header_json, lines_json
                     FROM sdk_documents WHERE org_id = ?1 AND doc_kind = ?2 AND document_id = ?3",
                    params![oid, obj_key, rid],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))
            })
            .await
            .map_err(open_err)?;
        let Some((id, status, econ_date, ver, hdr_json, lines_json)) = row else {
            return Ok(None);
        };
        let fields: BTreeMap<String, Value> = serde_json::from_str(&hdr_json).unwrap_or_default();
        let lines: Vec<Value> = serde_json::from_str(&lines_json).unwrap_or_default();
        let title = fields
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&econ_date)
            .to_owned();
        Ok(Some(DynamicObjectRecord {
            id,
            object_key: object_key.to_owned(),
            kind: "document".to_owned(),
            code: econ_date,
            title,
            parent_id: None,
            owner_id: None,
            status: Some(status),
            version: u64::try_from(ver).unwrap_or(1),
            fields,
            lines,
        }))
    } else {
        type CatRow = (
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            String,
            i64,
        );
        let row: Option<CatRow> = host
            .with_reader(move |conn| {
                conn.query_row(
                    "SELECT c.entry_id, c.code, c.title, c.parent_id, c.owner_id, c.fields_json,
                            COALESCE(v.version, 1)
                     FROM sdk_custom_catalogs c
                     LEFT JOIN sdk_object_versions v
                       ON v.org_id = c.org_id AND v.object_key = c.catalog_key AND v.record_id = c.entry_id
                     WHERE c.org_id = ?1 AND c.catalog_key = ?2 AND c.entry_id = ?3 AND c.active = 1",
                    params![oid, obj_key, rid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))
            })
            .await
            .map_err(open_err)?;
        let Some((id, code, title, parent_id, owner_id, fields_json, ver)) = row else {
            return Ok(None);
        };
        let fields: BTreeMap<String, Value> =
            serde_json::from_str(&fields_json).unwrap_or_default();
        Ok(Some(DynamicObjectRecord {
            id,
            object_key: object_key.to_owned(),
            kind: "catalog".to_owned(),
            code,
            title,
            parent_id,
            owner_id,
            status: None,
            version: u64::try_from(ver).unwrap_or(1),
            fields,
            lines: Vec::new(),
        }))
    }
}

/// Lists dynamic catalog or document records with optional text filter and limit.
pub async fn sdk_object_list(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    object_key: &str,
    is_document: bool,
    needle: Option<&str>,
    limit: usize,
) -> Result<Vec<DynamicObjectRecord>, ProblemDetails> {
    let oid = ctx.org_id.as_str().to_owned();
    let obj_key = object_key.to_owned();
    let needle_l = needle.unwrap_or("").trim().to_lowercase();
    let take = i64::try_from(limit.clamp(1, 200)).unwrap_or(50);

    if is_document {
        type DocListRow = (String, String, String, i64, String, String);
        let rows: Vec<DocListRow> = host
            .with_reader(move |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT document_id, status, economic_date, version, header_json, lines_json
                         FROM sdk_documents WHERE org_id = ?1 AND doc_kind = ?2
                         ORDER BY economic_date DESC, document_id ASC LIMIT ?3",
                    )
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                let out = stmt
                    .query_map(params![oid, obj_key, take], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    })
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                Ok(out)
            })
            .await
            .map_err(open_err)?;
        let mut out = Vec::new();
        for (id, status, econ, ver, hdr, lines_j) in rows {
            if !needle_l.is_empty() && !hdr.to_lowercase().contains(&needle_l) {
                continue;
            }
            let fields: BTreeMap<String, Value> = serde_json::from_str(&hdr).unwrap_or_default();
            let lines: Vec<Value> = serde_json::from_str(&lines_j).unwrap_or_default();
            out.push(DynamicObjectRecord {
                id,
                object_key: object_key.to_owned(),
                kind: "document".to_owned(),
                code: econ.clone(),
                title: fields
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(&econ)
                    .to_owned(),
                parent_id: None,
                owner_id: None,
                status: Some(status),
                version: u64::try_from(ver).unwrap_or(1),
                fields,
                lines,
            });
        }
        Ok(out)
    } else {
        type CatListRow = (
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            String,
            i64,
        );
        let rows: Vec<CatListRow> = host
            .with_reader(move |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT c.entry_id, c.code, c.title, c.parent_id, c.owner_id, c.fields_json,
                                COALESCE(v.version, 1)
                         FROM sdk_custom_catalogs c
                         LEFT JOIN sdk_object_versions v
                           ON v.org_id = c.org_id AND v.object_key = c.catalog_key AND v.record_id = c.entry_id
                         WHERE c.org_id = ?1 AND c.catalog_key = ?2 AND c.active = 1
                         ORDER BY c.code ASC, c.entry_id ASC LIMIT ?3",
                    )
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                let out = stmt
                    .query_map(params![oid, obj_key, take], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
                    })
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                Ok(out)
            })
            .await
            .map_err(open_err)?;
        let mut out = Vec::new();
        for (id, code, title, parent_id, owner_id, fields_json, ver) in rows {
            if !needle_l.is_empty()
                && !code.to_lowercase().contains(&needle_l)
                && !title.to_lowercase().contains(&needle_l)
            {
                continue;
            }
            let fields: BTreeMap<String, Value> =
                serde_json::from_str(&fields_json).unwrap_or_default();
            out.push(DynamicObjectRecord {
                id,
                object_key: object_key.to_owned(),
                kind: "catalog".to_owned(),
                code,
                title,
                parent_id,
                owner_id,
                status: None,
                version: u64::try_from(ver).unwrap_or(1),
                fields,
                lines: Vec::new(),
            });
        }
        Ok(out)
    }
}

/// Updates a dynamic object record with optimistic `version` CAS (`409` on mismatch).
pub async fn sdk_object_patch(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    object_key: &str,
    record_id: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    let existing = sdk_object_get(host, ctx, object_key, record_id, is_document)
        .await?
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("object `{object_key}/{record_id}` not found"),
            )
            .with_status(404)
        })?;
    if let Some(expected) = payload.get("expectedVersion").and_then(Value::as_u64)
        && expected != existing.version
    {
        return Err(ProblemDetails::from_code(
            "aifina.concurrency.version_conflict",
            format!("expected version {expected}, actual {}", existing.version),
        )
        .with_status(409));
    }

    let mut fields = existing.fields;
    if let Some(patch) = payload.get("fields").and_then(Value::as_object) {
        for (k, v) in patch {
            fields.insert(k.clone(), v.clone());
        }
    }
    let lines = payload
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or(existing.lines);
    let title = payload
        .get("title")
        .and_then(Value::as_str)
        .map_or(existing.title, str::to_owned);
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .map_or(existing.code, str::to_owned);
    let next_ver = existing
        .version
        .checked_add(1)
        .ok_or_else(|| db_err("version overflow"))?;
    let next_ver_i64 = i64::try_from(next_ver).map_err(|_| db_err("version overflow"))?;
    let exp_ver_i64 = i64::try_from(existing.version).map_err(|_| db_err("version overflow"))?;
    let fields_json = serde_json::to_string(&fields).map_err(|e| db_err(e.to_string()))?;
    let lines_json = serde_json::to_string(&lines).map_err(|e| db_err(e.to_string()))?;
    let search_text = format!("{code} {title} {fields_json}").to_lowercase();
    let ts = now_ms();

    let oid = ctx.org_id.as_str().to_owned();
    let obj_c = object_key.to_owned();
    let rid_c = record_id.to_owned();
    let code_c = code.clone();
    let title_c = title.clone();
    let updated = host
        .with_writer_connection(move |conn| {
            conn.execute_batch("BEGIN IMMEDIATE;")
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let res = (|| -> Result<bool, String> {
                let changed = if is_document {
                    conn.execute(
                        "UPDATE sdk_documents SET version = ?1, header_json = ?2, lines_json = ?3
                         WHERE org_id = ?4 AND doc_kind = ?5 AND document_id = ?6 AND version = ?7",
                        params![next_ver_i64, fields_json, lines_json, oid, obj_c, rid_c, exp_ver_i64],
                    )
                    .map_err(|e| e.to_string())?
                } else {
                    let v_changed = conn
                        .execute(
                            "UPDATE sdk_object_versions SET version = ?1
                             WHERE org_id = ?2 AND object_key = ?3 AND record_id = ?4 AND version = ?5",
                            params![next_ver_i64, oid, obj_c, rid_c, exp_ver_i64],
                        )
                        .map_err(|e| e.to_string())?;
                    if v_changed == 0 {
                        return Ok(false);
                    }
                    conn.execute(
                        "UPDATE sdk_custom_catalogs SET code = ?1, title = ?2, fields_json = ?3
                         WHERE org_id = ?4 AND catalog_key = ?5 AND entry_id = ?6",
                        params![code_c, title_c, fields_json, oid, obj_c, rid_c],
                    )
                    .map_err(|e| e.to_string())?
                };
                if changed == 0 {
                    return Ok(false);
                }
                if is_document {
                    conn.execute(
                        "UPDATE sdk_object_versions SET version = ?1 WHERE org_id = ?2 AND object_key = ?3 AND record_id = ?4",
                        params![next_ver_i64, oid, obj_c, rid_c],
                    )
                    .map_err(|e| e.to_string())?;
                }
                conn.execute(
                    "UPDATE sdk_studio_search_index SET code = ?1, title = ?2, search_text = ?3, updated_at_ms = ?4
                     WHERE org_id = ?5 AND object_key = ?6 AND record_id = ?7",
                    params![code_c, title_c, search_text, ts, oid, obj_c, rid_c],
                )
                .map_err(|e| e.to_string())?;
                Ok(true)
            })();
            match res {
                Ok(ok) => {
                    conn.execute_batch("COMMIT;")
                        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                    Ok(ok)
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    Err(SqliteOpenError::Backend(e))
                }
            }
        })
        .await
        .map_err(open_err)?;
    if !updated {
        return Err(ProblemDetails::from_code(
            "aifina.concurrency.version_conflict",
            "concurrent modification detected",
        )
        .with_status(409));
    }

    Ok(DynamicObjectRecord {
        id: record_id.to_owned(),
        object_key: object_key.to_owned(),
        kind: existing.kind,
        code,
        title,
        parent_id: existing.parent_id,
        owner_id: existing.owner_id,
        status: existing.status,
        version: next_ver,
        fields,
        lines,
    })
}

/// Deletes a dynamic object record after checking referential integrity (children / document links).
pub async fn sdk_object_delete(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    object_key: &str,
    record_id: &str,
    is_document: bool,
) -> Result<bool, ProblemDetails> {
    let oid = ctx.org_id.as_str().to_owned();
    let obj_c = object_key.to_owned();
    let rid_c = record_id.to_owned();
    let ref_check = host
        .with_reader(move |conn| {
            let child_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sdk_custom_catalogs WHERE org_id = ?1 AND (parent_id = ?2 OR owner_id = ?2) AND active = 1",
                    params![oid, rid_c],
                    |r| r.get(0),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let link_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sdk_document_links WHERE org_id = ?1 AND (source_id = ?2 OR target_id = ?2)",
                    params![oid, rid_c],
                    |r| r.get(0),
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            Ok((child_count, link_count))
        })
        .await
        .map_err(open_err)?;
    if ref_check.0 > 0 || ref_check.1 > 0 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.referential_integrity",
            format!("cannot delete `{object_key}/{record_id}`: still referenced"),
        )
        .with_status(409));
    }

    let oid2 = ctx.org_id.as_str().to_owned();
    let rid2 = record_id.to_owned();
    let deleted = host
        .with_writer_connection(move |conn| {
            let n = if is_document {
                conn.execute(
                    "DELETE FROM sdk_documents WHERE org_id = ?1 AND doc_kind = ?2 AND document_id = ?3",
                    params![oid2, obj_c, rid2],
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
            } else {
                conn.execute(
                    "DELETE FROM sdk_custom_catalogs WHERE org_id = ?1 AND catalog_key = ?2 AND entry_id = ?3",
                    params![oid2, obj_c, rid2],
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
            };
            let _ = conn.execute(
                "DELETE FROM sdk_object_versions WHERE org_id = ?1 AND object_key = ?2 AND record_id = ?3",
                params![oid2, obj_c, rid2],
            );
            let _ = conn.execute(
                "DELETE FROM sdk_studio_search_index WHERE org_id = ?1 AND object_key = ?2 AND record_id = ?3",
                params![oid2, obj_c, rid2],
            );
            Ok(n > 0)
        })
        .await
        .map_err(open_err)?;
    Ok(deleted)
}

/// Lightweight `{id, code, title}` reference lookup for forms.
pub async fn sdk_object_lookup(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    object_key: &str,
    needle: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, ProblemDetails> {
    let oid = ctx.org_id.as_str().to_owned();
    let obj_c = object_key.to_owned();
    let pat = format!("%{}%", needle.unwrap_or("").trim().to_lowercase());
    let take = i64::try_from(limit.clamp(1, 50)).unwrap_or(20);
    let rows: Vec<(String, String, String)> = host
        .with_reader(move |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT record_id, code, title FROM sdk_studio_search_index
                     WHERE org_id = ?1 AND object_key = ?2 AND search_text LIKE ?3
                     ORDER BY code ASC LIMIT ?4",
                )
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            let out = stmt
                .query_map(params![oid, obj_c, pat, take], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            Ok(out)
        })
        .await
        .map_err(open_err)?;
    Ok(rows
        .into_iter()
        .map(|(id, code, title)| json!({"id": id, "code": code, "title": title}))
        .collect())
}
