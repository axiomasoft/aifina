//! Transaction-bound commands and projections shared by TenantTx and LocalImmediateTx.
use crate::delivery::{Notice, Package, Result, denied, invalid};
use aifina_core::{
    CommandReceiptId, CustomRecordId, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_docs::adapters::studio_revision;
use aifina_ports::{DualDbSqlTx, SqlParam};
use aifina_studio::ir_canonical::RevisionCommand;
use ed25519_dalek::VerifyingKey;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use subtle::ConstantTimeEq;

fn scope(c: &TenantCtx, m: &str) -> Vec<SqlParam> {
    vec![c.org_id.as_str().into(), m.into()]
}
fn conflict() -> ProblemDetails {
    ProblemDetails::from_code("aifina.reghub.release_conflict", "Release is unavailable")
        .with_status(409)
}
fn jcs(v: &Value) -> Result<String> {
    canonicalize_jcs_string(v).map_err(invalid)
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| invalid(k))
}
fn int(v: &Value, k: &str) -> Result<i64> {
    v[k].as_i64().ok_or_else(|| invalid(k))
}
fn parse(s: &str) -> Result<Value> {
    serde_json::from_str(s).map_err(invalid)
}

async fn grant(db: &mut impl DualDbSqlTx, c: &TenantCtx, m: &str, scopes: &Value) -> Result<()> {
    let mut args = scope(c, m);
    args.extend([
        CustomRecordId::generate().to_string().into(),
        jcs(scopes)?.into(),
    ]);
    db.execute("INSERT INTO reghub_capability_tokens(org_id,module_id,id,granted_by_module) VALUES($1,$2,$3,$4)
      ON CONFLICT(org_id,module_id) WHERE token_sha256 IS NULL DO UPDATE SET granted_by_module=excluded.granted_by_module",args).await?;
    Ok(())
}
async fn mint(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    m: &str,
    p: &Value,
    now: i64,
) -> Result<()> {
    let grants = db
        .query_rows(
            "SELECT g.granted_by_module FROM reghub_capability_tokens g
        LEFT JOIN plg_module_epoch e USING(module_id)
        WHERE g.org_id=$1 AND g.module_id=$2 AND g.token_sha256 IS NULL
          AND (e.state IS NULL OR (e.state='ACTIVE' AND e.generation=$3))",
            vec![
                c.org_id.as_str().into(),
                m.into(),
                int(p, "generation")?.into(),
            ],
        )
        .await?;
    let allowed: Vec<String> = serde_json::from_str(
        grants
            .first()
            .ok_or_else(denied)?
            .text("granted_by_module")?,
    )
    .map_err(invalid)?;
    let scopes: Vec<String> = serde_json::from_value(p["scopes"].clone()).map_err(invalid)?;
    if !scopes.iter().all(|s| allowed.contains(s)) {
        return Err(denied());
    }
    db.execute(
        "DELETE FROM reghub_capability_tokens WHERE org_id=$1 AND expires_at_ms<=$2",
        vec![c.org_id.as_str().into(), now.into()],
    )
    .await?;
    db.execute("INSERT INTO reghub_capability_tokens(org_id,module_id,id,session_id,token_sha256,generation,scopes,expires_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        vec![c.org_id.as_str().into(),m.into(),CustomRecordId::generate().to_string().into(),c.session_id.as_str().into(),text(p,"digest")?.into(),int(p,"generation")?.into(),jcs(&p["scopes"])?.into(),int(p,"expiry")?.into()]).await?;
    Ok(())
}
async fn install(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    key: &VerifyingKey,
    p: &Value,
    now: i64,
) -> Result<Value> {
    let bytes = text(p, "afpkg")?;
    let pkg = Package::open(c, key, text(p, "notice")?.as_bytes(), bytes.as_bytes())?;
    let n = &pkg.notice;
    let m = n.module_id.as_str();
    let org = c.org_id.as_str();
    db.lock_entity(org, m).await?;
    let prev=db.query_rows("SELECT d.id,d.release_id,d.afpkg_sha256,e.state,COALESCE(o.payload_jcs,'{}') AS receipt
      FROM reghub_delivery d JOIN plg_module_epoch e USING(module_id)
      LEFT JOIN sys_outbox o ON o.org_id=d.org_id AND o.event_id=d.id AND o.topic='install_receipt'
      WHERE d.org_id=$1 AND d.module_id=$2",scope(c,m)).await?;
    if let Some(old) = prev.first() {
        if old.text("release_id")? != n.release_id.as_str()
            || old.text("afpkg_sha256")? != n.afpkg_sha256
            || old.text("state")? != "ACTIVE"
            || parse(old.text("receipt")?)?["deliveryId"].as_str() != n.delivery_id.as_deref()
        {
            return Err(conflict());
        }
        return Ok(json!({"receipt":old.text("id")?,"replayed":true}));
    }
    let id = CommandReceiptId::generate();
    db.execute("INSERT INTO reghub_delivery(org_id,module_id,id,release_id,package_id,vendor_id,display_name,version,afpkg_sha256,afpkg,installed_at_ms)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",vec![org.into(),m.into(),id.as_str().into(),n.release_id.as_str().into(),pkg.package.as_str().into(),pkg.vendor.as_str().into(),pkg.title.into(),pkg.version.into(),n.afpkg_sha256.as_str().into(),bytes.into(),now.into()]).await?;
    if db.execute("INSERT INTO reghub_org_installation(org_id,module_id,id,release_id,package_id,status,installed_at_ms)
        SELECT d.org_id,d.module_id,d.id,d.release_id,d.package_id,'INSTALLED',d.installed_at_ms
        FROM reghub_delivery d JOIN reghub_package_catalog c USING(package_id) JOIN reghub_package_release r USING(package_id,release_id)
        JOIN plg_module_epoch e USING(module_id) WHERE d.org_id=$1 AND d.module_id=$2 AND c.slug=d.module_id AND c.vendor_id=d.vendor_id
        AND r.afpkg_sha256=d.afpkg_sha256 AND r.version=d.version AND r.status='PUBLISHED' AND e.state='ACTIVE'",scope(c,m)).await?!=1{return Err(conflict());}
    let cmd = RevisionCommand::parse(
        studio_revision::PUBLISH,
        &json!({"moduleKey":m,"revisionId":CustomRecordId::generate(),"expectedGeneration":0,"isSandbox":false,"bundle":pkg.ast}),
        false,
    )?;
    let keys = BTreeMap::from([("axioma_ir_gate_v2".into(), *key)]);
    studio_revision::change_with_verifiers(db, c, false, &cmd, false, Some(&keys)).await?;
    grant(db, c, m, &json!(n.scopes)).await?;
    let mut event =
        json!({"eventId":id,"moduleId":m,"releaseId":n.release_id,"afpkgSha256":n.afpkg_sha256});
    if let Some(delivery) = &n.delivery_id {
        event["deliveryId"] = json!(delivery);
    }
    let payload = jcs(&event)?;
    db.execute("INSERT INTO sys_outbox(org_id,event_id,topic,payload_jcs,status,created_at_ms,occurred_at_ms) VALUES($1,$2,'install_receipt',$3,'PENDING',$4,$4)",vec![org.into(),id.as_str().into(),payload.into(),now.into()]).await?;
    Ok(json!({"receipt":id,"replayed":false}))
}
async fn revoke(db: &mut impl DualDbSqlTx, c: &TenantCtx, n: &Notice, now: i64) -> Result<Value> {
    let m = n.module_id.as_str();
    let org = c.org_id.as_str();
    db.lock_entity(org, m).await?;
    let rows=db.query_rows("SELECT id,release_id,afpkg_sha256,revoked_at_ms,display_name FROM reghub_delivery WHERE org_id=$1 AND module_id=$2",scope(c,m)).await?;
    let row = rows.first().ok_or_else(conflict)?;
    if row.text("release_id")? != n.release_id.as_str()
        || row.text("afpkg_sha256")? != n.afpkg_sha256
    {
        return Err(conflict());
    }
    let replay = row.oi("revoked_at_ms")?.is_some();
    if !replay {
        let args = vec![org.into(), m.into(), now.into()];
        db.execute("UPDATE reghub_delivery SET revoked_at_ms=$3 WHERE org_id=$1 AND module_id=$2 AND revoked_at_ms IS NULL",args.clone()).await?;
        db.execute(
            "UPDATE reghub_org_installation SET status='PARKED' WHERE org_id=$1 AND module_id=$2",
            scope(c, m),
        )
        .await?;
        db.execute(
            "DELETE FROM reghub_capability_tokens WHERE org_id=$1 AND module_id=$2",
            scope(c, m),
        )
        .await?;
        db.execute("UPDATE work_step_log SET state=CASE WHEN state='PREPARED' THEN 'PARKED_BY_KILL_SWITCH' ELSE 'PARKED_IN_DOUBT' END, updated_at_ms=$3 WHERE org_id=$1 AND module_id=$2 AND state IN ('PREPARED','SENT')",args).await?;
        db.execute("INSERT INTO axioma_ref_tombstone(tenant_id,ref_id,entity_type,display_code,display_name,archived_at)
          SELECT $1,id,'module',module_id,display_name,$2 FROM reghub_delivery WHERE org_id=$3 AND module_id=$4
          UNION ALL SELECT $1,r.id,r.entity_key,r.id,r.entity_key,$2 FROM cst_record r
          WHERE r.org_id=$3 AND NOT r.is_sandbox AND substr(r.entity_key,1,length($4)+1)=$4||'.'
          AND NOT EXISTS(SELECT 1 FROM axioma_ref_tombstone t WHERE t.tenant_id=$1 AND t.ref_id=r.id)",
            vec![c.tenant_id.as_str().into(),now.into(),org.into(),m.into()]).await?;
    }
    let epoch=db.query_rows("SELECT generation FROM plg_module_epoch WHERE module_id=$1 AND state='SECURITY_REVOKED'",vec![m.into()]).await?;
    Ok(
        json!({"receipt":row.text("id")?,"moduleId":m,"generation":epoch.first().ok_or_else(conflict)?.i("generation")?,"replayed":replay}),
    )
}

/// Run a host command inside an already fenced unit of work.
pub async fn write(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    cmd: &str,
    p: &Value,
    key: Option<&VerifyingKey>,
    local: bool,
) -> Result<Value> {
    db.verify_org(c).await?;
    let org = c.org_id.as_str();
    let now = int(p, "now")?;
    match cmd {
        "install" => {
            studio_revision::authorize_write(c, false, local)?;
            return install(db, c, key.ok_or_else(denied)?, p, now).await;
        }
        "revoke" => {
            let (n, _) = Notice::signed(
                c,
                key.ok_or_else(denied)?,
                text(p, "notice")?.as_bytes(),
                "revoke",
            )?;
            return revoke(db, c, &n, now).await;
        }
        "ack" => {
            db.execute("UPDATE sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2 AND topic='install_receipt' AND status='PENDING'",vec![org.into(),text(p,"event")?.into()]).await?;
        }
        "grant" | "mint" => {
            let m = text(p, "module")?;
            db.lock_entity(org, m).await?;
            if cmd == "mint" {
                mint(db, c, m, p, now).await?;
            } else {
                studio_revision::authorize_write(c, false, local)?;
                grant(db, c, m, &p["scopes"]).await?;
            }
        }
        _ => return Err(denied()),
    }
    Ok(Value::Null)
}

/// Host projections. A capability check never returns a digest to the caller.
pub async fn read(
    db: &mut impl DualDbSqlTx,
    c: &TenantCtx,
    view: &str,
    p: &Value,
) -> Result<Value> {
    db.verify_org(c).await?;
    let org = c.org_id.as_str();
    let args = vec![org.into()];
    match view {
        "verify" => {
            let digest = text(p, "digest")?;
            let rows=db.query_rows("SELECT t.token_sha256,t.scopes,g.granted_by_module FROM reghub_capability_tokens t
                JOIN reghub_capability_tokens g USING(org_id,module_id) LEFT JOIN plg_module_epoch e USING(module_id)
                WHERE t.org_id=$1 AND t.module_id=$2 AND t.session_id=$3 AND t.generation=$4 AND t.expires_at_ms>$5 AND g.token_sha256 IS NULL
                AND (e.state IS NULL OR (e.state='ACTIVE' AND e.generation=t.generation))",
                vec![org.into(),text(p,"module")?.into(),c.session_id.as_str().into(),int(p,"generation")?.into(),int(p,"now")?.into()]).await?;
            for row in rows {
                if bool::from(
                    row.text("token_sha256")?
                        .as_bytes()
                        .ct_eq(digest.as_bytes()),
                ) {
                    for col in ["scopes", "granted_by_module"] {
                        let scopes: Vec<String> =
                            serde_json::from_str(row.text(col)?).map_err(invalid)?;
                        if !scopes
                            .iter()
                            .any(|s| Some(s.as_str()) == p["scope"].as_str())
                        {
                            return Ok(json!(false));
                        }
                    }
                    return Ok(json!(true));
                }
            }
            Ok(json!(false))
        }
        "count" => Ok(json!(
            db.query_rows(
                "SELECT count(token_sha256) AS n FROM reghub_capability_tokens WHERE org_id=$1",
                args
            )
            .await?[0]
                .i("n")?
        )),
        "pending" => {
            // Prefer the requested delivery when several installs await ACK.
            // The caller compares the exact signed ID before posting anything.
            let preferred = match p["delivery"].as_str() {
                Some(id) => format!(r#"%"deliveryId":"{id}"%"#),
                None => r#"%"deliveryId":%"#.to_owned(),
            };
            let rows=db.query_rows("SELECT event_id,payload_jcs FROM sys_outbox WHERE org_id=$1 AND topic='install_receipt' AND status='PENDING' AND ($2='' OR event_id=$2)
                ORDER BY CASE WHEN payload_jcs LIKE $3 THEN $4 ELSE 1-$4 END,event_id LIMIT 1",
                vec![org.into(),text(p,"event")?.into(),preferred.into(),i64::from(p["delivery"].is_null()).into()]).await?;
            match rows.first() {
                Some(r) => {
                    Ok(json!({"event":r.text("event_id")?,"payload":r.text("payload_jcs")?}))
                }
                None => Ok(Value::Null),
            }
        }
        "active" => {
            let rows=db.query_rows("SELECT d.release_id,d.afpkg_sha256,e.generation,r.bundle_jcs FROM reghub_delivery d JOIN plg_module_epoch e USING(module_id)
                JOIN studio_schema_head h ON h.org_id=d.org_id AND h.module_key=d.module_id AND NOT h.is_sandbox
                JOIN studio_schema_revision r ON r.org_id=h.org_id AND r.module_key=h.module_key AND r.revision_id=h.revision_id AND NOT r.is_sandbox
                WHERE d.org_id=$1 AND d.revoked_at_ms IS NULL AND e.state='ACTIVE'",args).await?;
            let mut active = vec![];
            for row in rows {
                active.push(json!({"releaseId":row.text("release_id")?,"generation":row.i("generation")?,"digest":row.text("afpkg_sha256")?,"bundle":parse(row.text("bundle_jcs")?)?}));
            }
            Ok(Value::Array(active))
        }
        "catalog" => {
            let cursor = p["cursor"].as_str().unwrap_or("");
            let limit = p["limit"].as_i64().unwrap_or(50).clamp(1, 100);
            let fetch = limit + 1;
            let rows = db
                .query_rows(
                    "SELECT d.module_id,d.release_id,d.vendor_id,d.version,d.revoked_at_ms,e.generation,e.state,e.reason,
                            COALESCE(i.status,'') AS install_status,
                            COALESCE(g.granted_by_module,'[]') AS granted_scopes,
                            COALESCE(t.display_name,d.display_name) AS title
                     FROM reghub_delivery d
                     JOIN plg_module_epoch e USING(module_id)
                     LEFT JOIN reghub_org_installation i ON i.org_id=d.org_id AND i.module_id=d.module_id
                     LEFT JOIN reghub_capability_tokens g ON g.org_id=d.org_id AND g.module_id=d.module_id AND g.token_sha256 IS NULL
                     LEFT JOIN axioma_ref_tombstone t ON t.ref_id=d.id AND t.tenant_id=$2
                     WHERE d.org_id=$1 AND ($3='' OR d.module_id>$3)
                     ORDER BY d.module_id
                     LIMIT $4",
                    vec![org.into(), c.tenant_id.as_str().into(), cursor.into(), fetch.into()],
                )
                .await?;
            let has_more = rows.len() > limit as usize;
            let page_rows = if has_more {
                &rows[..limit as usize]
            } else {
                &rows[..]
            };
            let mut items = Vec::with_capacity(page_rows.len());
            let mut next_cursor: Option<String> = None;
            for r in page_rows {
                let m = r.text("module_id")?;
                next_cursor = Some(m.to_owned());
                let links = module_links(db, c, m).await?;
                items.push(plugin_item_json(org, r, links)?);
            }
            Ok(json!({
                "orgId": org,
                "complete": !has_more,
                "nextCursor": if has_more { json!(next_cursor) } else { Value::Null },
                "items": items
            }))
        }
        "module" => {
            let m = text(p, "module")?;
            let rows = db
                .query_rows(
                    "SELECT d.module_id,d.release_id,d.vendor_id,d.version,d.revoked_at_ms,e.generation,e.state,e.reason,
                            COALESCE(i.status,'') AS install_status,
                            COALESCE(g.granted_by_module,'[]') AS granted_scopes,
                            COALESCE(t.display_name,d.display_name) AS title
                     FROM reghub_delivery d
                     JOIN plg_module_epoch e USING(module_id)
                     LEFT JOIN reghub_org_installation i ON i.org_id=d.org_id AND i.module_id=d.module_id
                     LEFT JOIN reghub_capability_tokens g ON g.org_id=d.org_id AND g.module_id=d.module_id AND g.token_sha256 IS NULL
                     LEFT JOIN axioma_ref_tombstone t ON t.ref_id=d.id AND t.tenant_id=$3
                     WHERE d.org_id=$1 AND d.module_id=$2",
                    vec![org.into(), m.into(), c.tenant_id.as_str().into()],
                )
                .await?;
            let r = rows.first().ok_or_else(conflict)?;
            let links = module_links(db, c, m).await?;
            plugin_item_json(org, r, links)
        }
        "studio_sandboxes" => {
            let cursor = p["cursor"].as_str().unwrap_or("");
            let limit = p["limit"].as_i64().unwrap_or(50).clamp(1, 100);
            let fetch = limit + 1;
            let rows = db
                .query_rows(
                    "SELECT h.module_key,CASE WHEN h.is_sandbox THEN 1 ELSE 0 END AS is_sandbox_flag,h.generation,r.bundle_jcs
                     FROM studio_schema_head h
                     JOIN studio_schema_revision r
                       ON r.org_id=h.org_id AND r.is_sandbox=h.is_sandbox
                      AND r.module_key=h.module_key AND r.revision_id=h.revision_id
                     WHERE h.org_id=$1 AND ($2='' OR h.module_key>$2)
                     ORDER BY h.module_key, h.is_sandbox DESC
                     LIMIT $3",
                    vec![org.into(), cursor.into(), fetch.into()],
                )
                .await?;
            let has_more = rows.len() > limit as usize;
            let page_rows = if has_more {
                &rows[..limit as usize]
            } else {
                &rows[..]
            };
            let mut items = Vec::with_capacity(page_rows.len());
            let mut next_cursor: Option<String> = None;
            for r in page_rows {
                let project_id = r.text("module_key")?;
                next_cursor = Some(project_id.to_owned());
                items.push(studio_sandbox_json(org, r)?);
            }
            Ok(json!({
                "orgId": org,
                "complete": !has_more,
                "nextCursor": if has_more { json!(next_cursor) } else { Value::Null },
                "items": items
            }))
        }
        "studio_sandbox" => {
            let project_id = text(p, "projectId")?;
            let sb_rows = db
                .query_rows(
                    "SELECT h.module_key,CASE WHEN h.is_sandbox THEN 1 ELSE 0 END AS is_sandbox_flag,h.generation,r.bundle_jcs
                     FROM studio_schema_head h
                     JOIN studio_schema_revision r
                       ON r.org_id=h.org_id AND r.is_sandbox=h.is_sandbox
                      AND r.module_key=h.module_key AND r.revision_id=h.revision_id
                     WHERE h.org_id=$1 AND h.module_key=$2 AND h.is_sandbox",
                    vec![org.into(), project_id.into()],
                )
                .await?;
            if let Some(r) = sb_rows.first() {
                return studio_sandbox_json(org, r);
            }
            let prod_rows = db
                .query_rows(
                    "SELECT h.module_key FROM studio_schema_head h
                     WHERE h.org_id=$1 AND h.module_key=$2 AND NOT h.is_sandbox LIMIT 1",
                    vec![org.into(), project_id.into()],
                )
                .await?;
            if !prod_rows.is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.production_target_refused",
                    "Reference targets production company instead of isolated sandbox",
                )
                .with_status(403));
            }
            Err(ProblemDetails::from_code(
                "aifina.studio.unknown_sandbox",
                "Sandbox project not found",
            )
            .with_status(404))
        }
        "instance_plugins" => crate::instance_compat::list_instance_plugins(db, c, p).await,
        "instance_plugin_compat" => {
            crate::instance_compat::check_instance_plugin_compat(db, c, p).await
        }
        _ => Err(denied()),
    }
}

async fn module_links(db: &mut impl DualDbSqlTx, c: &TenantCtx, m: &str) -> Result<Vec<Value>> {
    let mut links = Vec::new();
    for link in db
        .query_rows(
            "SELECT l.target_id,COALESCE(t.entity_type,l.target_entity) AS entity
             FROM cst_module_link l
             LEFT JOIN axioma_ref_tombstone t ON t.ref_id=l.target_id AND t.tenant_id=$3
             WHERE l.org_id=$1 AND NOT l.is_sandbox AND substr(l.target_entity,1,length($2)+1)=$2||'.'
             ORDER BY l.id",
            vec![c.org_id.as_str().into(), m.into(), c.tenant_id.as_str().into()],
        )
        .await?
    {
        links.push(json!({"id": link.text("target_id")?, "entity": link.text("entity")?}));
    }
    Ok(links)
}

fn plugin_item_json(org: &str, r: &aifina_ports::SqlRow, links: Vec<Value>) -> Result<Value> {
    let module_id = r.text("module_id")?;
    let state = r.text("state")?;
    let reason = r.text("reason")?;
    let install_status = r.text("install_status")?;
    let revoked = r.oi("revoked_at_ms")?.is_some();
    let version = r.text("version")?;
    let vendor_id = r.text("vendor_id")?;
    let release_id = r.text("release_id")?;
    let generation = r.i("generation")?;
    let title = r.text("title")?;
    let required_abilities: Value =
        serde_json::from_str(r.text("granted_scopes")?).unwrap_or_else(|_| json!([]));
    let mode = if revoked || state == "SECURITY_REVOKED" || install_status == "UNINSTALLED" {
        "DISABLED"
    } else if state == "ACTIVE" && install_status != "PARKED" {
        "ACTIVE"
    } else {
        "READ_ONLY"
    };
    let compatible = reason != "COMPAT_GATE";
    let compatibility_note = if compatible {
        ""
    } else {
        "Несовместимая версия зависимости (COMPAT_GATE)"
    };
    let unavailable_reason = if mode == "DISABLED" {
        "Модуль отключён или отозван"
    } else if mode != "ACTIVE" {
        "Модуль приостановлен и доступен только для чтения"
    } else if !compatible {
        "Модуль несовместим с текущей версией платформы"
    } else {
        ""
    };
    Ok(json!({
        "moduleId": module_id,
        "version": version,
        "generation": generation,
        "title": title,
        "origin": format!("Каталог RegHub · {vendor_id} · {release_id}"),
        "mode": mode,
        "requiredAbilities": required_abilities,
        "compatible": compatible,
        "compatibilityNote": compatibility_note,
        "unavailableReason": unavailable_reason,
        "orgId": org,
        "links": links,
        "sourceConfirmed": true
    }))
}

fn studio_sandbox_json(org: &str, r: &aifina_ports::SqlRow) -> Result<Value> {
    let project_id = r.text("module_key")?;
    let generation = r.i("generation")?;
    let is_sandbox = r.i("is_sandbox_flag")? != 0;
    let bundle: Value = serde_json::from_str(r.text("bundle_jcs")?).unwrap_or(Value::Null);
    let version = bundle["version"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("v{generation}"));
    let title = bundle["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(project_id);
    let revoked =
        bundle["revoked"].as_bool().unwrap_or(false) || bundle["mode"].as_str() == Some("REVOKED");
    let raw_sb_org = bundle["sandboxOrgId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != org);
    let sandbox_org_id = if is_sandbox {
        raw_sb_org
            .map(str::to_owned)
            .unwrap_or_else(|| format!("sbx_{}", org.strip_prefix("org_").unwrap_or(org)))
    } else {
        String::new()
    };
    let mode = if revoked {
        "REVOKED"
    } else if is_sandbox {
        "ACTIVE"
    } else {
        "READ_ONLY"
    };
    let unavailable_reason = if revoked {
        bundle["unavailableReason"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Доступ к песочнице отозван")
    } else if !is_sandbox {
        "Опубликованное решение рабочей базы; открытие песочницы недоступно"
    } else {
        ""
    };
    Ok(json!({
        "projectId": project_id,
        "title": title,
        "version": version,
        "sandboxOrgId": sandbox_org_id,
        "isSandbox": is_sandbox,
        "mode": mode,
        "published": !is_sandbox,
        "unavailableReason": unavailable_reason,
        "orgId": org,
        "sourceConfirmed": true
    }))
}
