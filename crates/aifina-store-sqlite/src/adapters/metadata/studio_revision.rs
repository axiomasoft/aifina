//! Parameterized revision operations shared by TenantTx and the SQLite immediate writer.
use aifina_core::{ActorKind, CustomRecordId, ProblemDetails, TenantCtx};
use aifina_studio::{
    application::{
        bundle_service::AxiomaIrBundle,
        overlay_sandbox::{self, ActiveRevision, RevisionCommand},
        publish_gatekeeper::ReferenceLock,
    },
    ports::PublishGateValidator,
};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::{Param, TaxStorePort},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub use overlay_sandbox::{PREVIEW, PUBLISH, ROLLBACK};
/// Capability required by the trusted branch.
pub fn ability(sandbox: bool) -> &'static str {
    if sandbox {
        "studio.package.edit_sandbox"
    } else {
        "studio.package.publish_prod"
    }
}
/// Check the active persona before entering a revision transaction.
pub fn authorize_write(ctx: &TenantCtx, sandbox: bool, local: bool) -> Result<(), ProblemDetails> {
    if !sandbox && ctx.actor_kind != ActorKind::Human {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "interactive publisher required",
        )
        .with_status(403));
    }
    authorize(ctx, Some(ability(sandbox)), local)
}
fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.invalid_revision", detail.to_string()).with_status(422)
}
fn conflict() -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.head_conflict", "revision head changed")
        .with_status(409)
}
type Row = BTreeMap<String, String>;
fn field<'a>(r: &'a Row, k: &str) -> Result<&'a str, ProblemDetails> {
    r.get(k).map(String::as_str).ok_or_else(|| invalid(k))
}
fn scope(ctx: &TenantCtx, sandbox: bool, module: &str) -> Vec<Param> {
    vec![
        ctx.org_id.as_str().into(),
        Param::Bool(sandbox),
        module.into(),
    ]
}

const ACTIVE: &str = "SELECT r.bundle_jcs,r.revision_id,r.parent_revision_id,CAST(h.generation AS TEXT) AS generation FROM studio_schema_head h JOIN studio_schema_revision r USING(org_id,is_sandbox,module_key,revision_id) WHERE h.org_id=$1 AND h.is_sandbox=$2 AND h.module_key=$3";
const PEERS: &str = "SELECT r.bundle_jcs FROM studio_schema_head h JOIN studio_schema_revision r USING(org_id,is_sandbox,module_key,revision_id) WHERE h.org_id=$1 AND h.is_sandbox=$2 AND h.module_key<>$3";
const REVISION: &str = "INSERT INTO studio_schema_revision(org_id,is_sandbox,module_key,revision_id,parent_revision_id,bundle_ast_sha256,bundle_jcs) VALUES($1,$2,$3,$4,NULLIF($5,''),$6,$7) ON CONFLICT(org_id,is_sandbox,module_key,revision_id) DO NOTHING";
const CREATE: &str = "INSERT INTO studio_schema_head(org_id,is_sandbox,module_key,revision_id,generation) VALUES($1,$2,$3,$4,1) ON CONFLICT DO NOTHING";
const ADVANCE: &str = "UPDATE studio_schema_head SET revision_id=$4,generation=generation+1 WHERE org_id=$1 AND is_sandbox=$2 AND module_key=$3 AND generation=$5";
/// Idempotent scoped expression-index enqueue.
pub const QUEUE: &str = "INSERT INTO studio_index_job(org_id,is_sandbox,entity_key,field_key,build_state) VALUES($1,$2,$3,$4,'QUEUED_CONCURRENTLY') ON CONFLICT DO NOTHING";

/// Synchronous SPI sees only eligible account classes from the scoped transaction.
struct GlBalancePublishValidator {
    accounts: BTreeMap<String, String>,
    indexed: bool,
}
impl PublishGateValidator for GlBalancePublishValidator {
    fn validate(&self, bundle: &AxiomaIrBundle) -> Result<(), ProblemDetails> {
        for rule in bundle.posting_rules() {
            let debit = self.accounts.get(&rule.debit_account);
            if debit.is_none() || debit != self.accounts.get(&rule.credit_account) {
                return Err(invalid(
                    "posting pair lacks postable accounts of the same balance class",
                ));
            }
        }
        if bundle.has_reports() && !self.indexed {
            return Err(invalid("ERR_QUERY_MISSING_INDEX"));
        }
        Ok(())
    }
}

/// Read a head and revision in one statement.
pub async fn read(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sandbox: bool,
    module: &str,
) -> Result<Option<ActiveRevision>, ProblemDetails> {
    verify_org(db, ctx).await?;
    db.rows(ACTIVE, scope(ctx, sandbox, module))
        .await?
        .first()
        .map(|r| {
            let generation = field(r, "generation")?.parse().map_err(invalid)?;
            if let Some(head) = overlay_sandbox::cached(ctx, sandbox, module)
                && head.generation == generation
                && head.revision_id.as_str() == field(r, "revision_id")?
                && head.bundle_jcs == field(r, "bundle_jcs")?
            {
                return Ok((*head).clone());
            }
            Ok(ActiveRevision {
                module_key: module.into(),
                revision_id: CustomRecordId::parse(field(r, "revision_id")?).map_err(invalid)?,
                generation,
                is_sandbox: sandbox,
                bundle_jcs: field(r, "bundle_jcs")?.into(),
            })
        })
        .transpose()
}

// A slot accepts additive extensions, but two modules cannot own the same binding.
// The SDK validates each individual page. Account for the combined slot here while
// the branch lock protects the snapshot of published peers.
#[derive(Default)]
struct Mounts {
    fields: BTreeSet<(String, String, String)>,
    budgets: BTreeMap<(String, String), (usize, usize)>,
}
impl Mounts {
    fn include(&mut self, jcs: &str) -> Result<(), ProblemDetails> {
        let ast: Value = serde_json::from_str(jcs).map_err(invalid)?;
        for link in ast["moduleLinks"].as_array().into_iter().flatten() {
            let name = |v: &Value| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid("missing extension identity"))
            };
            let target = name(&link["target"])?;
            let slot = name(&link["slot"])?;
            if !self.fields.insert((
                target.clone(),
                slot.clone(),
                name(&link["module_link"]["field"])?,
            )) {
                return Err(invalid("duplicate slot binding"));
            }
            let (sections, widgets) = self.budgets.entry((target, slot)).or_insert((1, 0));
            let mut pending: Vec<_> = link["ui_nodes"].as_array().into_iter().flatten().collect();
            while let Some(node) = pending.pop() {
                if node["component"] == "AfSection" {
                    *sections += 1;
                } else {
                    *widgets += 1;
                }
                pending.extend(node["children"].as_array().into_iter().flatten());
            }
            aifina_studio::domain::catalog_guard::CatalogGuard::check_budget(
                *sections, *widgets, 0,
            )?;
        }
        Ok(())
    }
}

/// Apply an admitted publication or rollback inside the caller’s transaction.
pub async fn change(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sandbox: bool,
    cmd: &RevisionCommand,
    indexed: bool,
) -> Result<ActiveRevision, ProblemDetails> {
    verify_org(db, ctx).await?;
    // Serialize all modules in this scope so reference admission also sees committed peers.
    db.lock(
        ctx.org_id.as_str(),
        if sandbox {
            "studio.overlay"
        } else {
            "studio.live"
        },
    )
    .await?;
    let args = || scope(ctx, sandbox, &cmd.module_key);
    let current = db.rows(ACTIVE, args()).await?.pop();
    let generation = current
        .as_ref()
        .map(|r| field(r, "generation")?.parse::<i64>().map_err(invalid))
        .transpose()?
        .unwrap_or(0);
    if generation != cmd.expected_generation {
        return Err(conflict());
    }
    let mut lock = ReferenceLock::default();
    // A movement is the durable posting evidence for the source of a CST edge.
    let posted = "SELECT DISTINCT e.target_entity FROM cst_ref_edges e JOIN cst_reg_movements m
        ON m.org_id=e.org_id AND m.is_sandbox=e.is_sandbox AND m.record_id=e.source_id
        WHERE e.org_id=$1 AND e.is_sandbox=$2";
    for row in db
        .rows(
            posted,
            vec![ctx.org_id.as_str().into(), Param::Bool(sandbox)],
        )
        .await?
    {
        let target = field(&row, "target_entity")?;
        if target
            .rsplit_once('.')
            .is_some_and(|(m, _)| m == cmd.module_key)
        {
            lock.retained.insert(target.into());
        }
    }
    let mut mounts = Mounts::default();
    for r in db.rows(PEERS, args()).await? {
        mounts.include(field(&r, "bundle_jcs")?)?;
        AxiomaIrBundle::parse(field(&r, "bundle_jcs")?.as_bytes())?
            .extend_lock(&cmd.module_key, &mut lock);
    }
    let publish = cmd.bundle()?;
    let jcs = if let Some(bundle) = publish {
        let old = current
            .as_ref()
            .map(|r| AxiomaIrBundle::parse(field(r, "bundle_jcs")?.as_bytes()))
            .transpose()?;
        let mut accounts = BTreeMap::new();
        for code in bundle
            .posting_rules()
            .iter()
            .flat_map(|r| [&r.debit_account, &r.credit_account])
        {
            if accounts.contains_key(code) {
                continue;
            }
            let rows=db.rows("SELECT DISTINCT v.account_class FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id WHERE v.org_id=$1 AND v.code=$2 AND v.is_postable AND v.superseded_by_id IS NULL AND v.valid_to IS NULL AND a.closed_on IS NULL AND a.book_scope IN ('RSBU','SHARED')",vec![ctx.org_id.as_str().into(),code.as_str().into()]).await?;
            if let [r] = rows.as_slice() {
                accounts.insert(code.clone(), field(r, "account_class")?.into());
            }
        }
        let jcs = cmd.admit_bundle(
            &bundle,
            old.as_ref(),
            &lock,
            &GlBalancePublishValidator { accounts, indexed },
        )?;
        mounts.include(&jcs)?;
        let mut params = args();
        let parent = current
            .as_ref()
            .map(|r| field(r, "revision_id"))
            .transpose()?
            .unwrap_or("");
        params.extend([
            cmd.revision_id.as_str().into(),
            parent.into(),
            bundle.ast_digest()?.as_str().into(),
            jcs.as_str().into(),
        ]);
        if db.execute(REVISION, params).await? != 1 {
            return Err(conflict());
        }
        for (entity, key) in bundle.indexes() {
            db.execute(
                QUEUE,
                vec![
                    ctx.org_id.as_str().into(),
                    Param::Bool(sandbox),
                    entity.as_str().into(),
                    key.into(),
                ],
            )
            .await?;
        }
        jcs
    } else {
        if current
            .as_ref()
            .and_then(|r| r.get("parent_revision_id"))
            .map(String::as_str)
            != Some(cmd.revision_id.as_str())
        {
            return Err(conflict());
        }
        let mut params = args();
        params.push(cmd.revision_id.as_str().into());
        let target=db.rows("SELECT bundle_jcs FROM studio_schema_revision WHERE org_id=$1 AND is_sandbox=$2 AND module_key=$3 AND revision_id=$4",params).await?.pop().ok_or_else(conflict)?;
        let jcs = field(&target, "bundle_jcs")?;
        let bundle = AxiomaIrBundle::parse(jcs.as_bytes())?;
        bundle.validate_references(&lock)?;
        mounts.include(jcs)?;
        jcs.into()
    };
    let mut params = args();
    params.push(cmd.revision_id.as_str().into());
    let sql = if generation == 0 {
        CREATE
    } else {
        params.push(Param::Int(generation));
        ADVANCE
    };
    if db.execute(sql, params).await? != 1 {
        return Err(conflict());
    }
    Ok(ActiveRevision {
        module_key: cmd.module_key.clone(),
        revision_id: cmd.revision_id.clone(),
        generation: generation.checked_add(1).ok_or_else(conflict)?,
        is_sandbox: sandbox,
        bundle_jcs: jcs,
    })
}

/// Dispatch a revision through the immediate SQLite writer.
pub fn local_change(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    sandbox: bool,
) -> Result<ActiveRevision, ProblemDetails> {
    use futures_util::FutureExt;
    authorize_write(ctx, sandbox, true)?;
    let cmd = RevisionCommand::parse(key, v, sandbox)?;
    let indexed=conn.prepare("EXPLAIN QUERY PLAN SELECT id FROM cst_record WHERE org_id=?1 AND is_sandbox=?2 AND entity_key=?3").map_err(super::db)?.query_map((ctx.org_id.as_str(),sandbox,&cmd.module_key),|r|r.get::<_,String>(3)).map_err(super::db)?.collect::<Result<Vec<_>,_>>().map_err(super::db)?.iter().any(|p|p.contains("(org_id=?"));
    change(
        &mut crate::adapters::tax::transaction::Transaction(conn),
        ctx,
        sandbox,
        &cmd,
        indexed,
    )
    .now_or_never()
    .ok_or_else(|| invalid("local revision yielded"))?
}

/// Execute a signed report or return the persisted active revision.
pub async fn view(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sandbox: bool,
    module: &str,
    report: Option<&str>,
) -> Result<Value, ProblemDetails> {
    let Some(head) = read(db, ctx, sandbox, module).await? else {
        return Ok(Value::Null);
    };
    let Some(key) = report else {
        return serde_json::to_value(&head).map_err(invalid);
    };
    // CST has no trusted row-level direction dimension; scoped readers fail closed.
    if ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.security.rls_violation",
            "partial CST report scope",
        )
        .with_status(403));
    }
    let ast = AxiomaIrBundle::parse(head.bundle_jcs.as_bytes())?;
    let mut plan = aifina_studio::application::custom_report_compiler::CustomReport::compile(
        &ast,
        key,
        ctx.read_sensitive,
    )?;
    let args = scope(ctx, sandbox, &plan.entity);
    // Each child row joins only its unique scoped parent. Root measures never join lines.
    for sql in [
        "SELECT '' AS branch,CAST(data_json AS TEXT) AS data FROM cst_record WHERE org_id=$1 AND is_sandbox=$2 AND entity_key=$3",
        "SELECT l.collection_key AS branch,CAST(l.data_json AS TEXT) AS data FROM cst_lines l JOIN cst_record r ON r.org_id=l.org_id AND r.is_sandbox=l.is_sandbox AND r.id=l.record_id WHERE r.org_id=$1 AND r.is_sandbox=$2 AND r.entity_key=$3",
    ] {
        for r in db.rows(sql, args.clone()).await? {
            plan.accumulate(field(&r, "branch")?, field(&r, "data")?)?;
        }
    }
    serde_json::to_value(plan.result()?).map_err(invalid)
}

/// Resolve namespaces outside the legacy custom prefixes against published definitions.
pub async fn namespaces(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sandbox: bool,
    key: &str,
    v: &Value,
) -> Result<Vec<String>, ProblemDetails> {
    let mut allowed = vec!["cst".to_string(), "custom".into()];
    if !matches!(key, "studio.record.create" | "studio.link.create") {
        return Ok(allowed);
    }
    for entity in [
        v["entityKey"].as_str(),
        v["source"]["entity"].as_str(),
        v["target"]["entity"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        let Some((module, name)) = entity.rsplit_once('.') else {
            continue;
        };
        if matches!(module, "cst" | "custom") {
            continue;
        }
        let head = read(db, ctx, sandbox, module)
            .await?
            .ok_or_else(|| invalid("unknown Studio namespace"))?;
        let ast: Value = serde_json::from_str(&head.bundle_jcs).map_err(invalid)?;
        if !["catalogs", "documents"]
            .into_iter()
            .flat_map(|group| ast[group].as_array().into_iter().flatten())
            .any(|e| e["key"] == name)
        {
            return Err(invalid("unknown published entity"));
        }
        allowed.push(module.to_owned());
    }
    Ok(allowed)
}

/// Check native capability and requested branch before idempotency replay.
pub fn admit_local(
    ctx: &TenantCtx,
    key: &str,
    body: &Value,
    sandbox: bool,
) -> Result<bool, ProblemDetails> {
    let revision = matches!(key, PREVIEW | PUBLISH | ROLLBACK);
    if revision || sandbox {
        authorize_write(ctx, sandbox, true)?;
    }
    if revision {
        RevisionCommand::parse(key, body, sandbox)?;
    }
    Ok(revision)
}
