//! Metadata-to-DDL auto-promotion, revision recovery tracking, studio search indexing, and
//! persistent dynamic object CRUD for PostgreSQL 19 (`FORCE ROW LEVEL SECURITY`).

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_sdk_metadata::{MetadataBundle, SchemaChange, plan_evolution};
use aifina_store_sqlite::sdk_adapters::doc_cas;
pub use aifina_store_sqlite::sdk_adapters::metadata_ddl::{
    DynamicObjectRecord, PromoteMetadataReceipt, bundle_digest_sha256, entity_physical_table,
};
use erp_sdk_schema_gen::{compile_evolution_plan, compile_metadata_to_tables, validate_sql_ident};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::{PgSdkBackend, backend::sql_error, ops::db_err};

/// The domain installer also creates the metadata revision, search and version tables.
pub const SDK_METADATA_PG_SCHEMA_SQL: &str = super::schema::SDK_PG19_SCHEMA_SQL;

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn migration_required(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.schema.migration_required", detail.into()).with_status(503)
}

/// Makes `CREATE POLICY <name> ON <table> ...` idempotent by prepending `DROP POLICY IF EXISTS`.
fn make_pg_policy_idempotent(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 128);
    for line in sql.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("CREATE POLICY ") {
            let mut parts = rest.split_whitespace();
            if let (Some(policy), Some(on_kw), Some(table)) =
                (parts.next(), parts.next(), parts.next())
                && on_kw.eq_ignore_ascii_case("ON")
            {
                out.push_str(&format!("DROP POLICY IF EXISTS {policy} ON {table};\n"));
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Promotes `target` [`MetadataBundle`] onto PostgreSQL 19 with `ENABLE/FORCE ROW LEVEL SECURITY`
/// using [`erp_sdk_schema_gen::compile_evolution_plan`] + `compile_metadata_to_tables`.
pub async fn promote_metadata_bundle(
    admin_pool: &PgPool,
    target: &MetadataBundle,
    enable_migrations: bool,
) -> Result<PromoteMetadataReceipt, ProblemDetails> {
    let (digest_sha256, bundle_json) = bundle_digest_sha256(target)?;
    let target_tables = compile_metadata_to_tables(target).map_err(|e| {
        ProblemDetails::from_code("aifina.metadata.ddl_compile_failed", e.to_string())
            .with_status(422)
    })?;

    if enable_migrations {
        sqlx::raw_sql(SDK_METADATA_PG_SCHEMA_SQL)
            .execute(admin_pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
    }

    let rev_table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_tables WHERE schemaname = 'public' AND tablename = 'sdk_metadata_revisions')",
    )
    .fetch_one(admin_pool)
    .await
    .map_err(|e| db_err(e.to_string()))?;

    let prev_opt: Option<(String, String)> = if rev_table_exists {
        sqlx::query_as(
            "SELECT digest_sha256, bundle_json FROM sdk_metadata_revisions
             WHERE status = 'applied' ORDER BY revision_id DESC LIMIT 1",
        )
        .fetch_optional(admin_pool)
        .await
        .map_err(|e| db_err(e.to_string()))?
    } else {
        None
    };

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

    for change in &plan.diff.changes {
        if let SchemaChange::AddEntity { entity_key, .. } = change {
            let prefix = format!("{entity_key}.");
            for tbl in &target_tables {
                if tbl.entity_key.starts_with(&prefix) {
                    let pg = tbl.render_pg19_sql().map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.metadata.ddl_compile_failed",
                            e.to_string(),
                        )
                        .with_status(422)
                    })?;
                    steps.push(erp_sdk_schema_gen::SqlMigrationStep {
                        description: format!("create tabular section `{}`", tbl.entity_key),
                        pg_sql: pg,
                        sqlite_sql: String::new(),
                    });
                }
            }
        }
    }

    let mut missing_tables = Vec::new();
    for tbl in &target_tables {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_tables WHERE schemaname = 'public' AND tablename = $1)",
        )
        .bind(&tbl.physical_name)
        .fetch_one(admin_pool)
        .await
        .map_err(|e| db_err(e.to_string()))?;
        if !exists {
            missing_tables.push(tbl.physical_name.clone());
        }
    }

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
            "PG19 schema migration required ({} step(s), missing tables: {})",
            steps.len(),
            missing_tables.join(", ")
        )));
    }

    let rev_id: i64 = sqlx::query_scalar(
        "INSERT INTO sdk_metadata_revisions (digest_sha256, bundle_json, status, error_detail, applied_at_ms)
         VALUES ($1, $2, 'pending', NULL, $3) RETURNING revision_id",
    )
    .bind(&digest_sha256)
    .bind(&bundle_json)
    .bind(now_ms())
    .fetch_one(admin_pool)
    .await
    .map_err(|e| db_err(e.to_string()))?;

    let mut tx = admin_pool
        .begin()
        .await
        .map_err(|e| db_err(e.to_string()))?;
    let run = async {
        let mut tables_created = 0usize;
        let mut columns_added = 0usize;
        let mut steps_applied = 0usize;

        for tbl in &target_tables {
            if missing_tables.contains(&tbl.physical_name) {
                let sql = make_pg_policy_idempotent(&tbl.render_pg19_sql().map_err(|e| {
                    format!("compile {}: {e}", tbl.physical_name)
                })?);
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                tables_created += 1;
                steps_applied += 1;
            }
        }
        for step in &steps {
            if step.pg_sql.trim().is_empty() {
                continue;
            }
            let sql = make_pg_policy_idempotent(&step.pg_sql);
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("{}: {e}", step.description))?;
            if step.description.starts_with("add column") {
                columns_added += 1;
            } else if step.description.starts_with("create ") {
                tables_created += 1;
            }
            steps_applied += 1;
        }
        for tbl in &target_tables {
            validate_sql_ident(&tbl.physical_name).map_err(|e| e.to_string())?;
            for col in &tbl.columns {
                validate_sql_ident(&col.name).map_err(|e| e.to_string())?;
                let def = match col.pg_type.as_str() {
                    "BIGINT" | "INTEGER" => "0",
                    "BOOLEAN" => "FALSE",
                    "BYTEA" => "'\\x'::bytea",
                    "JSONB" => "'{}'::jsonb",
                    _ => "''",
                };
                let alter = format!(
                    "ALTER TABLE {} ADD COLUMN IF NOT EXISTS {} {} DEFAULT {def};",
                    tbl.physical_name, col.name, col.pg_type
                );
                sqlx::raw_sql(sqlx::AssertSqlSafe(alter))
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        let table_list = target_tables
            .iter()
            .map(|tbl| tbl.physical_name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let grant_sql = if table_list.is_empty() {
            String::new()
        } else {
            format!(
                "DO $$ BEGIN
                   IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'aifina_app') THEN
                     GRANT USAGE ON SCHEMA public TO aifina_app;
                     GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {table_list} TO aifina_app;
                   END IF;
                   IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'axioma_app') THEN
                     GRANT USAGE ON SCHEMA public TO axioma_app;
                     GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {table_list} TO axioma_app;
                   END IF;
                 END $$;"
            )
        };
        if !grant_sql.is_empty() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(grant_sql))
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }

        sqlx::query(
            "UPDATE sdk_metadata_revisions SET status = 'applied', applied_at_ms = $1 WHERE revision_id = $2",
        )
        .bind(now_ms())
        .bind(rev_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        Ok::<_, String>((tables_created, columns_added, steps_applied))
    }
    .await;

    let (tables_created, columns_added, steps_applied) = match run {
        Ok(counts) => {
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            counts
        }
        Err(err) => {
            let _ = tx.rollback().await;
            let _ = sqlx::query(
                "UPDATE sdk_metadata_revisions SET status = 'failed', error_detail = $1 WHERE revision_id = $2",
            )
            .bind(&err)
            .bind(rev_id)
            .execute(admin_pool)
            .await;
            return Err(
                ProblemDetails::from_code("aifina.metadata.ddl_apply_failed", err).with_status(500),
            );
        }
    };

    Ok(PromoteMetadataReceipt {
        status: "applied".to_owned(),
        revision_id: Some(rev_id),
        digest_sha256,
        tables_created,
        columns_added,
        steps_applied,
    })
}

/// Inserts a new dynamic catalog or document record under PG19 `FORCE RLS`.
pub async fn sdk_object_create(
    backend: &PgSdkBackend,
    ctx: &TenantCtx,
    object_key: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    let org_id = ctx.org_id.as_str().to_owned();
    let object_key = object_key.to_owned();
    let payload = payload.clone();
    backend
        .exec_write(ctx, move |tx| {
            Box::pin(
                async move { create_on(tx, &org_id, &object_key, is_document, &payload).await },
            )
        })
        .await
}

async fn create_on(
    tx: &mut sqlx::PgConnection,
    org_id: &str,
    object_key: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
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
    let economic_date = if is_document {
        let value = payload
            .get("economicDate")
            .or_else(|| payload.get("economic_date"));
        Some(doc_cas::required_date(value)?.to_string())
    } else {
        None
    };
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

    if is_document {
        sqlx::query(
            "INSERT INTO sdk_documents (
                org_id, document_id, doc_kind, status, economic_date, party_id,
                currency, total_minor, required_capability, version, header_json, lines_json
             ) VALUES ($1, $2, $3, 'draft', $4, $5, $6, $7, NULL, 1, $8, $9)",
        )
        .bind(org_id)
        .bind(&id)
        .bind(object_key)
        .bind(&economic_date)
        .bind(&party_id)
        .bind(&currency)
        .bind(total_minor)
        .bind(&fields_json)
        .bind(&lines_json)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?;
    } else {
        sqlx::query(
            "INSERT INTO sdk_custom_catalogs (
                org_id, catalog_key, entry_id, code, title, parent_id, owner_id,
                is_folder, fields_json, active
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, FALSE, $8, TRUE)",
        )
        .bind(org_id)
        .bind(object_key)
        .bind(&id)
        .bind(&code)
        .bind(&title)
        .bind(&parent_id)
        .bind(&owner_id)
        .bind(&fields_json)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?;
    }
    sqlx::query(
        "INSERT INTO sdk_object_versions (org_id, object_key, record_id, version)
         VALUES ($1, $2, $3, 1)
         ON CONFLICT (org_id, object_key, record_id) DO UPDATE SET version = 1",
    )
    .bind(org_id)
    .bind(object_key)
    .bind(&id)
    .execute(&mut *tx)
    .await
    .map_err(sql_error)?;
    sqlx::query(
        "INSERT INTO sdk_studio_search_index (org_id, object_key, record_id, code, title, search_text, updated_at_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (org_id, object_key, record_id) DO UPDATE SET
           code = EXCLUDED.code, title = EXCLUDED.title,
           search_text = EXCLUDED.search_text, updated_at_ms = EXCLUDED.updated_at_ms",
    )
    .bind(org_id)
    .bind(object_key)
    .bind(&id)
    .bind(&code)
    .bind(&title)
    .bind(&search_text)
    .bind(now_ms())
    .execute(&mut *tx)
    .await
    .map_err(sql_error)?;

    Ok(DynamicObjectRecord {
        id,
        object_key: object_key.to_owned(),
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

/// Reads a single dynamic catalog or document record under PG19 `FORCE RLS`.
pub async fn sdk_object_get(
    backend: &PgSdkBackend,
    ctx: &TenantCtx,
    object_key: &str,
    record_id: &str,
    is_document: bool,
) -> Result<Option<DynamicObjectRecord>, ProblemDetails> {
    let object_key = object_key.to_owned();
    let record_id = record_id.to_owned();
    backend
        .exec_read(ctx, move |tx| {
            Box::pin(async move { get_on(tx, &object_key, &record_id, is_document).await })
        })
        .await
}

async fn get_on(
    tx: &mut sqlx::PgConnection,
    object_key: &str,
    record_id: &str,
    is_document: bool,
) -> Result<Option<DynamicObjectRecord>, ProblemDetails> {
    if is_document {
        let row = sqlx::query(
            "SELECT document_id, status, economic_date, version, header_json, lines_json
             FROM sdk_documents WHERE doc_kind = $1 AND document_id = $2",
        )
        .bind(object_key)
        .bind(record_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(sql_error)?;
        row.map(|r| -> Result<DynamicObjectRecord, ProblemDetails> {
            let hdr: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
            let lines_j: String = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
            let econ: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
            let ver: i64 = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
            let fields: BTreeMap<String, Value> = serde_json::from_str(&hdr).unwrap_or_default();
            let lines: Vec<Value> = serde_json::from_str(&lines_j).unwrap_or_default();
            Ok(DynamicObjectRecord {
                id: r.try_get(0).map_err(|e| db_err(e.to_string()))?,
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
                status: Some(r.try_get(1).map_err(|e| db_err(e.to_string()))?),
                version: u64::try_from(ver).unwrap_or(1),
                fields,
                lines,
            })
        })
        .transpose()
    } else {
        let row = sqlx::query(
            "SELECT c.entry_id, c.code, c.title, c.parent_id, c.owner_id, c.fields_json,
                    COALESCE(v.version, 1)
             FROM sdk_custom_catalogs c
             LEFT JOIN sdk_object_versions v
               ON v.org_id = c.org_id AND v.object_key = c.catalog_key AND v.record_id = c.entry_id
             WHERE c.catalog_key = $1 AND c.entry_id = $2 AND c.active = TRUE",
        )
        .bind(object_key)
        .bind(record_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(sql_error)?;
        row.map(|r| -> Result<DynamicObjectRecord, ProblemDetails> {
            let fields_j: String = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
            let ver: i64 = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
            Ok(DynamicObjectRecord {
                id: r.try_get(0).map_err(|e| db_err(e.to_string()))?,
                object_key: object_key.to_owned(),
                kind: "catalog".to_owned(),
                code: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
                title: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
                parent_id: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
                owner_id: r.try_get(4).map_err(|e| db_err(e.to_string()))?,
                status: None,
                version: u64::try_from(ver).unwrap_or(1),
                fields: serde_json::from_str(&fields_j).unwrap_or_default(),
                lines: Vec::new(),
            })
        })
        .transpose()
    }
}

/// Lists dynamic catalog or document records under PG19 `FORCE RLS`.
pub async fn sdk_object_list(
    backend: &PgSdkBackend,
    ctx: &TenantCtx,
    object_key: &str,
    is_document: bool,
    needle: Option<&str>,
    limit: usize,
) -> Result<Vec<DynamicObjectRecord>, ProblemDetails> {
    let object_key = object_key.to_owned();
    let needle = needle.map(str::to_owned);
    backend
        .exec_read(ctx, move |tx| {
            Box::pin(async move {
                list_on(tx, &object_key, is_document, needle.as_deref(), limit).await
            })
        })
        .await
}

async fn list_on(
    tx: &mut sqlx::PgConnection,
    object_key: &str,
    is_document: bool,
    needle: Option<&str>,
    limit: usize,
) -> Result<Vec<DynamicObjectRecord>, ProblemDetails> {
    let take = i64::try_from(limit.clamp(1, 200)).unwrap_or(50);
    let needle_l = needle.unwrap_or("").trim().to_lowercase();
    let mut out = Vec::new();
    if is_document {
        let rows = sqlx::query(
            "SELECT document_id, status, economic_date, version, header_json, lines_json
             FROM sdk_documents WHERE doc_kind = $1
             ORDER BY economic_date DESC, document_id ASC LIMIT $2",
        )
        .bind(object_key)
        .bind(take)
        .fetch_all(&mut *tx)
        .await
        .map_err(sql_error)?;
        for r in rows {
            let hdr: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
            if !needle_l.is_empty() && !hdr.to_lowercase().contains(&needle_l) {
                continue;
            }
            let econ: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
            let ver: i64 = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
            let lines_j: String = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
            let fields: BTreeMap<String, Value> = serde_json::from_str(&hdr).unwrap_or_default();
            out.push(DynamicObjectRecord {
                id: r.try_get(0).map_err(|e| db_err(e.to_string()))?,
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
                status: Some(r.try_get(1).map_err(|e| db_err(e.to_string()))?),
                version: u64::try_from(ver).unwrap_or(1),
                fields,
                lines: serde_json::from_str(&lines_j).unwrap_or_default(),
            });
        }
    } else {
        let rows = sqlx::query(
            "SELECT c.entry_id, c.code, c.title, c.parent_id, c.owner_id, c.fields_json,
                    COALESCE(v.version, 1)
             FROM sdk_custom_catalogs c
             LEFT JOIN sdk_object_versions v
               ON v.org_id = c.org_id AND v.object_key = c.catalog_key AND v.record_id = c.entry_id
             WHERE c.catalog_key = $1 AND c.active = TRUE
             ORDER BY c.code ASC, c.entry_id ASC LIMIT $2",
        )
        .bind(object_key)
        .bind(take)
        .fetch_all(&mut *tx)
        .await
        .map_err(sql_error)?;
        for r in rows {
            let code: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
            let title: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
            if !needle_l.is_empty()
                && !code.to_lowercase().contains(&needle_l)
                && !title.to_lowercase().contains(&needle_l)
            {
                continue;
            }
            let fields_j: String = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
            let ver: i64 = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
            out.push(DynamicObjectRecord {
                id: r.try_get(0).map_err(|e| db_err(e.to_string()))?,
                object_key: object_key.to_owned(),
                kind: "catalog".to_owned(),
                code,
                title,
                parent_id: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
                owner_id: r.try_get(4).map_err(|e| db_err(e.to_string()))?,
                status: None,
                version: u64::try_from(ver).unwrap_or(1),
                fields: serde_json::from_str(&fields_j).unwrap_or_default(),
                lines: Vec::new(),
            });
        }
    }
    Ok(out)
}

// Diagnose a failed guarded write on the same connection. Only absence is a non-error for DELETE.
async fn ensure_absent(
    conn: &mut sqlx::PgConnection,
    org_id: &str,
    object_key: &str,
    record_id: &str,
    is_document: bool,
) -> Result<(), ProblemDetails> {
    let sql = if is_document {
        "SELECT status, version FROM sdk_documents
         WHERE org_id = $1 AND doc_kind = $2 AND document_id = $3"
    } else {
        "SELECT NULL, v.version FROM sdk_custom_catalogs c
         LEFT JOIN sdk_object_versions v ON v.org_id = c.org_id AND v.object_key = c.catalog_key AND v.record_id = c.entry_id
         WHERE c.org_id = $1 AND c.catalog_key = $2 AND c.entry_id = $3"
    };
    let current: Option<(Option<String>, Option<i64>)> = sqlx::query_as(sql)
        .bind(org_id)
        .bind(object_key)
        .bind(record_id)
        .fetch_optional(conn)
        .await
        .map_err(sql_error)?;
    doc_cas::check_absent(is_document, current)
}

/// Updates a dynamic object record under PG19 `FORCE RLS` with optimistic `version` CAS.
pub async fn sdk_object_patch(
    backend: &PgSdkBackend,
    ctx: &TenantCtx,
    object_key: &str,
    record_id: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    let org_id = ctx.org_id.as_str().to_owned();
    let object_key = object_key.to_owned();
    let record_id = record_id.to_owned();
    let payload = payload.clone();
    backend
        .exec_write(ctx, move |tx| {
            Box::pin(async move {
                patch_on(tx, &org_id, &object_key, &record_id, is_document, &payload).await
            })
        })
        .await
}

async fn patch_on(
    tx: &mut sqlx::PgConnection,
    org_id: &str,
    object_key: &str,
    record_id: &str,
    is_document: bool,
    payload: &Value,
) -> Result<DynamicObjectRecord, ProblemDetails> {
    let expected = doc_cas::expected_version(payload)?;
    let existing = get_on(tx, object_key, record_id, is_document)
        .await?
        .ok_or_else(doc_cas::not_found)?;
    let (exp_ver_i64, next_ver_i64) = doc_cas::patch_versions(is_document, &existing, expected)?;
    let next_ver = u64::try_from(next_ver_i64).map_err(|_| db_err("invalid version"))?;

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
    let fields_json = serde_json::to_string(&fields).map_err(|e| db_err(e.to_string()))?;
    let lines_json = serde_json::to_string(&lines).map_err(|e| db_err(e.to_string()))?;
    let search_text = format!("{code} {title} {fields_json}").to_lowercase();

    let rows_affected = if is_document {
        sqlx::query(
            "UPDATE sdk_documents SET version = $1, header_json = $2, lines_json = $3
             WHERE doc_kind = $4 AND document_id = $5 AND status = 'draft' AND version = $6 AND org_id = $7",
        )
        .bind(next_ver_i64)
        .bind(&fields_json)
        .bind(&lines_json)
        .bind(object_key)
        .bind(record_id)
        .bind(exp_ver_i64)
        .bind(org_id)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?
        .rows_affected()
    } else {
        let vc = sqlx::query(
            "UPDATE sdk_object_versions SET version = $1
             WHERE object_key = $2 AND record_id = $3 AND version = $4",
        )
        .bind(next_ver_i64)
        .bind(object_key)
        .bind(record_id)
        .bind(exp_ver_i64)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?
        .rows_affected();
        if vc == 0 {
            0
        } else {
            sqlx::query(
                "UPDATE sdk_custom_catalogs SET code = $1, title = $2, fields_json = $3
                 WHERE catalog_key = $4 AND entry_id = $5",
            )
            .bind(&code)
            .bind(&title)
            .bind(&fields_json)
            .bind(object_key)
            .bind(record_id)
            .execute(&mut *tx)
            .await
            .map_err(sql_error)?
            .rows_affected()
        }
    };
    if rows_affected != 1 {
        ensure_absent(tx, org_id, object_key, record_id, is_document).await?;
        return Err(doc_cas::not_found());
    }
    if is_document {
        sqlx::query(
            "INSERT INTO sdk_object_versions (org_id, object_key, record_id, version)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (org_id, object_key, record_id) DO UPDATE SET version = EXCLUDED.version",
        )
        .bind(org_id)
        .bind(object_key)
        .bind(record_id)
        .bind(next_ver_i64)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?;
    }
    sqlx::query(
        "INSERT INTO sdk_studio_search_index
            (org_id, object_key, record_id, code, title, search_text, updated_at_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (org_id, object_key, record_id) DO UPDATE SET
            code = EXCLUDED.code,
            title = EXCLUDED.title,
            search_text = EXCLUDED.search_text,
            updated_at_ms = EXCLUDED.updated_at_ms",
    )
    .bind(org_id)
    .bind(object_key)
    .bind(record_id)
    .bind(&code)
    .bind(&title)
    .bind(&search_text)
    .bind(now_ms())
    .execute(&mut *tx)
    .await
    .map_err(sql_error)?;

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

/// Deletes a dynamic object record under PG19 `FORCE RLS` after referential-integrity checks.
pub async fn sdk_object_delete(
    backend: &PgSdkBackend,
    ctx: &TenantCtx,
    object_key: &str,
    record_id: &str,
    is_document: bool,
    expected_version: u32,
) -> Result<bool, ProblemDetails> {
    let org_id = ctx.org_id.as_str().to_owned();
    let object_key = object_key.to_owned();
    let record_id = record_id.to_owned();
    backend
        .exec_write(ctx, move |tx| {
            Box::pin(async move {
                delete_on(
                    tx,
                    &org_id,
                    &object_key,
                    &record_id,
                    is_document,
                    expected_version,
                )
                .await
            })
        })
        .await
}

async fn delete_on(
    tx: &mut sqlx::PgConnection,
    org_id: &str,
    object_key: &str,
    record_id: &str,
    is_document: bool,
    expected_version: u32,
) -> Result<bool, ProblemDetails> {
    let expected = i64::from(doc_cas::require_version(Some(expected_version))?);
    let children: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sdk_custom_catalogs WHERE org_id = $2 AND (parent_id = $1 OR owner_id = $1) AND active = TRUE",
    )
    .bind(record_id)
    .bind(org_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(sql_error)?;
    let links: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sdk_document_links WHERE org_id = $2 AND (source_doc_id = $1 OR target_entity_id = $1)",
    )
    .bind(record_id)
    .bind(org_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(sql_error)?;
    if children > 0 || links > 0 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.referential_integrity",
            format!("cannot delete `{object_key}/{record_id}`: still referenced"),
        )
        .with_status(409));
    }
    let sql = if is_document {
        "DELETE FROM sdk_documents WHERE org_id = $1 AND doc_kind = $2 AND document_id = $3
         AND status = 'draft' AND version = $4"
    } else {
        // Lock the version first, in the same order as catalog PATCH.
        "DELETE FROM sdk_custom_catalogs WHERE org_id = $1 AND catalog_key = $2 AND entry_id = $3
         AND EXISTS (SELECT 1 FROM sdk_object_versions
                     WHERE org_id = $1 AND object_key = $2 AND record_id = $3 AND version = $4 FOR UPDATE)"
    };
    let deleted = sqlx::query(sql)
        .bind(org_id)
        .bind(object_key)
        .bind(record_id)
        .bind(expected)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?
        .rows_affected();
    if deleted != 1 {
        ensure_absent(tx, org_id, object_key, record_id, is_document).await?;
        return Ok(false);
    }
    sqlx::query(
        "DELETE FROM sdk_object_versions WHERE object_key = $1 AND record_id = $2 AND org_id = $3",
    )
    .bind(object_key)
    .bind(record_id)
    .bind(org_id)
    .execute(&mut *tx)
    .await
    .map_err(sql_error)?;
    sqlx::query("DELETE FROM sdk_studio_search_index WHERE object_key = $1 AND record_id = $2 AND org_id = $3")
        .bind(object_key)
        .bind(record_id)
        .bind(org_id)
        .execute(&mut *tx)
        .await
        .map_err(sql_error)?;
    Ok(true)
}

/// Lightweight `{id, code, title}` reference lookup under PG19 `FORCE RLS`.
pub async fn sdk_object_lookup(
    backend: &PgSdkBackend,
    ctx: &TenantCtx,
    object_key: &str,
    needle: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, ProblemDetails> {
    let object_key = object_key.to_owned();
    let needle = needle.map(str::to_owned);
    backend
        .exec_read(ctx, move |tx| {
            Box::pin(async move { lookup_on(tx, &object_key, needle.as_deref(), limit).await })
        })
        .await
}

async fn lookup_on(
    tx: &mut sqlx::PgConnection,
    object_key: &str,
    needle: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>, ProblemDetails> {
    let pat = format!("%{}%", needle.unwrap_or("").trim().to_lowercase());
    let take = i64::try_from(limit.clamp(1, 50)).unwrap_or(20);
    let rows = sqlx::query(
        "SELECT record_id, code, title FROM sdk_studio_search_index
         WHERE object_key = $1 AND search_text LIKE $2
         ORDER BY code ASC LIMIT $3",
    )
    .bind(object_key)
    .bind(&pat)
    .bind(take)
    .fetch_all(&mut *tx)
    .await
    .map_err(sql_error)?;
    rows.into_iter()
        .map(|r| {
            Ok(json!({
                "id": r.try_get::<String, _>(0).map_err(|e| db_err(e.to_string()))?,
                "code": r.try_get::<String, _>(1).map_err(|e| db_err(e.to_string()))?,
                "title": r.try_get::<String, _>(2).map_err(|e| db_err(e.to_string()))?,
            }))
        })
        .collect()
}
