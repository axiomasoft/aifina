//! Parameterized revision operations shared by TenantTx and the SQLite immediate writer.
use aifina_core::{ActorKind, CustomRecordId, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, SqlParam as Param, sql_batch::value_batches};
use aifina_studio::{
    application::{
        bundle_service::AxiomaIrBundle,
        overlay_sandbox::{self, ActiveRevision, RevisionCommand},
        publish_gatekeeper::ReferenceLock,
    },
    ports::PublishGateValidator,
};
use aifina_tax::adapters::dispatch::authorize;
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
macro_rules! queue_insert {
    () => {
        "INSERT INTO studio_index_job(org_id,is_sandbox,entity_key,field_key,build_state)"
    };
}
const QUEUE_INSERT: &str = queue_insert!();
/// Idempotent scoped expression-index enqueue.
pub const QUEUE: &str = concat!(
    queue_insert!(),
    " VALUES($1,$2,$3,$4,'QUEUED_CONCURRENTLY') ON CONFLICT DO NOTHING"
);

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
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    sandbox: bool,
    module: &str,
) -> Result<Option<ActiveRevision>, ProblemDetails> {
    db.verify_org(ctx).await?;
    db.query_rows(ACTIVE, scope(ctx, sandbox, module))
        .await?
        .first()
        .map(|r| {
            let generation = r.text("generation")?.parse().map_err(invalid)?;
            if let Some(head) = overlay_sandbox::cached(ctx, sandbox, module)
                && head.generation == generation
                && head.revision_id.as_str() == r.text("revision_id")?
                && head.bundle_jcs == r.text("bundle_jcs")?
            {
                return Ok((*head).clone());
            }
            Ok(ActiveRevision {
                module_key: module.into(),
                revision_id: CustomRecordId::parse(r.text("revision_id")?).map_err(invalid)?,
                generation,
                is_sandbox: sandbox,
                bundle_jcs: r.text("bundle_jcs")?.into(),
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
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    sandbox: bool,
    cmd: &RevisionCommand,
    indexed: bool,
) -> Result<ActiveRevision, ProblemDetails> {
    change_with_verifiers(db, ctx, sandbox, cmd, indexed, None).await
}

/// Admit a delivery with the host's pinned attestation keys, preserving all
/// reference, composition, account and revision checks of normal publication.
pub async fn change_with_verifiers(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    sandbox: bool,
    cmd: &RevisionCommand,
    indexed: bool,
    keys: Option<&BTreeMap<String, ed25519_dalek::VerifyingKey>>,
) -> Result<ActiveRevision, ProblemDetails> {
    db.verify_org(ctx).await?;
    // Serialize all modules in this scope so reference admission also sees committed peers.
    db.lock_entity(
        ctx.org_id.as_str(),
        if sandbox {
            "studio.overlay"
        } else {
            "studio.live"
        },
    )
    .await?;
    let args = || scope(ctx, sandbox, &cmd.module_key);
    let current = db.query_rows(ACTIVE, args()).await?.pop();
    let generation = current
        .as_ref()
        .map(|r| r.text("generation")?.parse::<i64>().map_err(invalid))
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
        .query_rows(
            posted,
            vec![ctx.org_id.as_str().into(), Param::Bool(sandbox)],
        )
        .await?
    {
        let target = row.text("target_entity")?;
        if target
            .rsplit_once('.')
            .is_some_and(|(m, _)| m == cmd.module_key)
        {
            lock.retained.insert(target.into());
        }
    }
    let mut mounts = Mounts::default();
    for r in db.query_rows(PEERS, args()).await? {
        mounts.include(r.text("bundle_jcs")?)?;
        AxiomaIrBundle::parse(r.text("bundle_jcs")?.as_bytes())?
            .extend_lock(&cmd.module_key, &mut lock);
    }
    let publish = cmd.bundle()?;
    let jcs = if let Some(bundle) = publish {
        let old = current
            .as_ref()
            .map(|r| AxiomaIrBundle::parse(r.text("bundle_jcs")?.as_bytes()))
            .transpose()?;
        let mut accounts = BTreeMap::new();
        let codes = bundle
            .posting_rules()
            .iter()
            .flat_map(|rule| [&rule.debit_account, &rule.credit_account])
            .collect::<BTreeSet<_>>();
        let lookups = codes
            .into_iter()
            .map(|code| Ok([ctx.org_id.as_str().into(), code.as_str().into()]));
        for batch in value_batches(lookups) {
            let (values, params) = batch?;
            let sql = format!(
                "WITH batch(org,code) AS (VALUES {values})
                SELECT v.code, MIN(v.account_class) AS account_class FROM batch b
                JOIN fin_account_version v ON v.org_id=b.org AND v.code=b.code
                JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id
                WHERE v.is_postable AND v.superseded_by_id IS NULL AND v.valid_to IS NULL
                AND a.closed_on IS NULL AND a.book_scope IN ('RSBU','SHARED')
                GROUP BY v.code HAVING COUNT(DISTINCT v.account_class)=1"
            );
            for row in db.query_rows(&sql, params).await? {
                accounts.insert(row.s("code")?, row.s("account_class")?);
            }
        }
        let validator = GlBalancePublishValidator { accounts, indexed };
        let jcs = if let Some(keys) = keys.filter(|_| !sandbox) {
            String::from_utf8(
                aifina_studio::application::publish_gatekeeper::prepare_revision(
                    &bundle,
                    old.as_ref(),
                    &lock,
                    &validator,
                    keys,
                )?,
            )
            .map_err(invalid)?
        } else {
            cmd.admit_bundle(&bundle, old.as_ref(), &lock, &validator)?
        };
        mounts.include(&jcs)?;
        let mut params = args();
        let parent = current
            .as_ref()
            .map(|r| r.text("revision_id"))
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
        let jobs = bundle.indexes().map(|(entity, key)| {
            Ok([
                ctx.org_id.as_str().into(),
                Param::Bool(sandbox),
                entity.as_str().into(),
                key.into(),
                Param::from("QUEUED_CONCURRENTLY"),
            ])
        });
        for batch in value_batches(jobs) {
            let (values, params) = batch?;
            db.execute(
                &format!("{QUEUE_INSERT} VALUES {values} ON CONFLICT DO NOTHING"),
                params,
            )
            .await?;
        }
        jcs
    } else {
        if current
            .as_ref()
            .map(|r| r.os("parent_revision_id"))
            .transpose()?
            .flatten()
            .as_deref()
            != Some(cmd.revision_id.as_str())
        {
            return Err(conflict());
        }
        let mut params = args();
        params.push(cmd.revision_id.as_str().into());
        let target=db.query_rows("SELECT bundle_jcs FROM studio_schema_revision WHERE org_id=$1 AND is_sandbox=$2 AND module_key=$3 AND revision_id=$4",params).await?.pop().ok_or_else(conflict)?;
        let jcs = target.text("bundle_jcs")?;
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

/// Execute a signed report or return the persisted active revision as JSON text.
pub async fn view(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    sandbox: bool,
    module: &str,
    report: Option<&str>,
) -> Result<String, ProblemDetails> {
    let Some(head) = read(db, ctx, sandbox, module).await? else {
        return Ok("null".to_owned());
    };
    let Some(key) = report else {
        return aifina_core::canonicalize_jcs_string(&head).map_err(invalid);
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
        for r in db.query_rows(sql, args.clone()).await? {
            plan.accumulate(r.text("branch")?, r.text("data")?)?;
        }
    }
    aifina_core::canonicalize_jcs_string(&plan.result()?).map_err(invalid)
}

/// Resolve namespaces outside the legacy custom prefixes against published definitions.
pub async fn namespaces(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    sandbox: bool,
    key: &str,
    raw_json: &str,
) -> Result<Vec<String>, ProblemDetails> {
    let v: Value = serde_json::from_str(raw_json).map_err(invalid)?;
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
    body_json: &str,
    sandbox: bool,
) -> Result<bool, ProblemDetails> {
    let body: Value = serde_json::from_str(body_json).map_err(invalid)?;
    let revision = matches!(key, PREVIEW | PUBLISH | ROLLBACK);
    if revision || sandbox {
        authorize_write(ctx, sandbox, true)?;
    }
    if revision {
        RevisionCommand::parse(key, &body, sandbox)?;
    }
    Ok(revision)
}
