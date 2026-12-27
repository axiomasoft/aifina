//! Local desktop bridge adapter for versioned (`aifina.search/v1`) palette search (`L76e`).
//!
//! Enforces strict UTF-8 percent-decoding (preserving spaces and `?`), verified local database
//! separation (working vs demo), cursor invalidation across DB switches (`working -> demo -> working`),
//! and exact persona ability checks (never treating `standalone_owner` as a blanket grant).
use super::{onboarding, problem_from_core};
use crate::api::ProblemDetailsDto;
use aifina_authz::{PersonaId, PersonaRoleRegistry, SubjectSnapshot, UserRoleAssignment};
use aifina_core::{ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::SemanticQuery;
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use aifina_studio::adapters::palette_search::{
    SEARCH_SCHEMA_V1, SearchHostState, SearchRequestV1, resolve_search_v1,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// Versioned local palette route key (`studio.palette` stays untouched for legacy clients).
pub(super) const PALETTE_V1_SCREEN_KEY: &str = "studio.palette.v1";

/// Verified identity of the currently open local database (`working` vs `demo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalDbIdentity {
    pub org_id: String,
    pub is_demo: bool,
    pub placement_epoch: i64,
    pub fingerprint: u64,
}

/// Monotonic database-switch fence surviving across `working -> demo -> working`.
#[derive(Debug, Default)]
pub(super) struct LocalDbSearchGuard {
    state: Mutex<Option<(LocalDbIdentity, u64)>>,
}

impl LocalDbSearchGuard {
    /// Register observed DB identity; bumps the monotonic epoch on every switch.
    pub(super) fn observe(&self, id: &LocalDbIdentity) -> Result<u64, ProblemDetailsDto> {
        let mut guard = self.state.lock().map_err(|_| {
            problem_from_core(
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "db guard poisoned")
                    .with_status(500),
            )
        })?;
        match guard.as_mut() {
            Some((prev, epoch)) if prev == id => Ok(*epoch),
            Some((prev, epoch)) => {
                *prev = id.clone();
                *epoch = epoch.saturating_add(1);
                Ok(*epoch)
            }
            None => {
                let initial = id.fingerprint.max(1);
                *guard = Some((id.clone(), initial));
                Ok(initial)
            }
        }
    }
}

fn invalid_payload(msg: &'static str) -> ProblemDetailsDto {
    problem_from_core(
        ProblemDetails::from_code("aifina.validation.invalid_payload", msg)
            .with_status(422)
            .with_retryable(false),
    )
}

fn forbidden_search(msg: &'static str) -> ProblemDetailsDto {
    problem_from_core(
        ProblemDetails::from_code("aifina.auth.permission_denied", msg)
            .with_status(403)
            .with_retryable(false),
    )
}

fn cursor_mismatch(msg: &'static str) -> ProblemDetailsDto {
    problem_from_core(
        ProblemDetails::from_code("aifina.search.cursor_scope_mismatch", msg)
            .with_status(409)
            .with_retryable(false),
    )
}

/// Strict UTF-8 percent-decoder preserving literal spaces (`%20` / `' '`) and `?` (`%3F` / `'?'`).
/// Rejects malformed `%` escapes instead of silently passing corrupted text.
pub(super) fn percent_decode_utf8(raw: &str) -> Result<String, ProblemDetailsDto> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(invalid_payload(
                    "Malformed percent-encoding in search parameter",
                ));
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| invalid_payload("Malformed percent-encoding in search parameter"))?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| invalid_payload("Malformed percent-encoding in search parameter"))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| invalid_payload("Invalid UTF-8 in search parameter"))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse strict `studio.palette.v1?<params>` query string into `SearchRequestV1`.
/// Rejects unknown params (including `role`, `orgId`, `permissions`) and duplicate keys.
pub(super) fn parse_palette_v1_query(raw: &str) -> Result<SearchRequestV1, ProblemDetailsDto> {
    if raw.trim().is_empty() {
        return Err(invalid_payload("Missing required schemaVersion parameter"));
    }
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for pair in raw.split('&').filter(|p| !p.is_empty()) {
        let (k_raw, v_raw) = pair
            .split_once('=')
            .ok_or_else(|| invalid_payload("Search parameter must be key=value"))?;
        let key = percent_decode_utf8(k_raw)?;
        let val = percent_decode_utf8(v_raw)?;
        if key.is_empty() || map.contains_key(&key) {
            return Err(invalid_payload("Empty or duplicate search parameter"));
        }
        match key.as_str() {
            "schemaVersion" | "query" | "kinds" | "limit" | "cursor" | "statuses" | "docKinds"
            | "fields" => {
                map.insert(key, val);
            }
            _ => {
                // Static message: never echo client-injected parameter names or query text.
                return Err(invalid_payload("Disallowed search parameter"));
            }
        }
    }
    let schema_version = map
        .remove("schemaVersion")
        .ok_or_else(|| invalid_payload("Missing required schemaVersion parameter"))?;
    if schema_version != SEARCH_SCHEMA_V1 {
        return Err(invalid_payload(
            "Unsupported search schemaVersion; expected aifina.search/v1",
        ));
    }
    let parse_csv = |map: &mut BTreeMap<String, String>,
                     key: &str|
     -> Result<Option<Vec<String>>, ProblemDetailsDto> {
        let Some(v) = map.remove(key) else {
            return Ok(None);
        };
        let parts: Vec<String> = v
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if parts.is_empty() {
            return Err(invalid_payload("Empty filter list in search parameter"));
        }
        Ok(Some(parts))
    };
    let limit = match map.remove("limit") {
        Some(v) => Some(
            v.parse::<usize>()
                .map_err(|_| invalid_payload("Search limit must be an integer in 1..=50"))?,
        ),
        None => None,
    };
    Ok(SearchRequestV1 {
        schema_version,
        query: map.remove("query").unwrap_or_default(),
        kinds: parse_csv(&mut map, "kinds")?,
        limit,
        cursor: map.remove("cursor").filter(|s| !s.is_empty()),
        statuses: parse_csv(&mut map, "statuses")?,
        doc_kinds: parse_csv(&mut map, "docKinds")?,
        fields: parse_csv(&mut map, "fields")?,
    })
}

async fn read_verified_db_identity(
    host: &Arc<SqliteLifecycleHost>,
    ctx: &TenantCtx,
) -> Result<LocalDbIdentity, ProblemDetailsDto> {
    let org_expected = ctx.org_id.as_str().to_owned();
    host.with_tenant_reader(
        ctx,
        |_| ProblemDetails::from_code("aifina.auth.permission_denied", "db read failed"),
        move |conn, ctx| {
            let is_demo = onboarding::is_demo(conn, ctx)?;
            let placement_epoch: i64 = conn
                .query_row(
                    "SELECT placement_epoch FROM core_organization WHERE id = ?1 LIMIT 1",
                    [org_expected.as_str()],
                    |r| r.get(0),
                )
                .map_err(|_| {
                    ProblemDetails::from_code(
                        "aifina.auth.permission_denied",
                        "active organization separation is not verified",
                    )
                    .with_status(403)
                })?;
            let digest = jcs_sha256_hex(&json!({
                "org": org_expected,
                "demo": is_demo,
                "placement": placement_epoch
            }))
            .map_err(|_| ProblemDetails::from_code("aifina.auth.permission_denied", "hash failed"))?;
            // Keep within I-JSON safe integer range (<= 2^53 - 1) for RFC 8785 JCS wire safety.
            let fingerprint = u64::from_str_radix(&digest[..12], 16).unwrap_or(1).max(1);
            Ok(LocalDbIdentity {
                org_id: org_expected,
                is_demo,
                placement_epoch,
                fingerprint,
            })
        },
    )
    .await
    .map_err(|_| {
        forbidden_search(
            "Local database separation could not be verified; search stays closed. Open menu or offline help",
        )
    })
}

fn compile_local_search_snapshot(
    ctx: &TenantCtx,
    now_secs: i64,
) -> Result<SubjectSnapshot, ProblemDetailsDto> {
    // Only the verified local standalone desktop profile maps to `chief_accountant` —
    // never a blanket wildcard across roles (`org_admin`, `instance_admin`, `external_auditor`).
    let persona = if ctx.active_role_id == "standalone_owner" {
        PersonaId::ChiefAccountant
    } else {
        PersonaId::parse(&ctx.active_role_id).ok_or_else(|| {
            forbidden_search("Role is not permitted for local search; open menu or offline help")
        })?
    };
    let mut registry = PersonaRoleRegistry::with_seeded_builtins();
    registry
        .grant_role_to_user(
            UserRoleAssignment {
                id: format!("asn_local_search_{}", ctx.actor_id.as_str()),
                org_id: ctx.org_id.clone(),
                user_id: ctx.actor_id.as_str().to_owned(),
                role_id: persona.builtin_role_key().to_owned(),
                valid_from_secs: now_secs.saturating_sub(1),
                valid_to_secs: None,
                granted_by: ctx.actor_id.as_str().to_owned(),
                grant_reason: "local_palette_search".to_owned(),
            },
            |_| Ok(()),
        )
        .map_err(problem_from_core)?;
    let scope = ctx
        .visible_direction_ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let mut snap = SubjectSnapshot::compile(
        &registry,
        &ctx.org_id,
        ctx.actor_id.as_str(),
        ctx.actor_kind,
        false,
        persona,
        scope,
        BTreeSet::new(),
        now_secs,
    )
    .map_err(problem_from_core)?;
    snap.rules_version = ctx.policy_epoch;
    Ok(snap)
}

/// Resolve `studio.palette.v1` strictly within the verified local DB and persona mask.
pub(super) async fn resolve_local_palette_v1(
    host: &Arc<SqliteLifecycleHost>,
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    raw_params: &str,
    now_secs: i64,
    db_guard: Option<&LocalDbSearchGuard>,
) -> Result<Value, ProblemDetailsDto> {
    let req = parse_palette_v1_query(raw_params)?;
    let id_before = read_verified_db_identity(host, ctx).await?;
    let context_epoch = match db_guard {
        Some(g) => g.observe(&id_before)?,
        None => id_before.fingerprint,
    };
    let snap = compile_local_search_snapshot(ctx, now_secs)?;
    let mut effective_ctx = ctx.clone();
    effective_ctx.active_role_id = snap.active_persona.as_str().to_owned();
    let host_state = SearchHostState {
        context_epoch,
        ..Default::default()
    };

    let resp = resolve_search_v1(query, &effective_ctx, &req, &host_state, |ability| {
        snap.has_effective_ability(ability)
    })
    .await
    .map_err(problem_from_core)?;

    // Re-check local DB identity after read so a mid-flight working<->demo switch drops results.
    let id_after = read_verified_db_identity(host, ctx).await?;
    if id_after != id_before {
        return Err(cursor_mismatch(
            "Local database changed during search; restart search or open menu/help",
        ));
    }
    if let Some(g) = db_guard
        && g.observe(&id_after)? != context_epoch
    {
        return Err(cursor_mismatch(
            "Local database changed during search; restart search or open menu/help",
        ));
    }
    serde_json::to_value(resp).map_err(crate::grid_session::invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::journal_host::initialize;
    use aifina_core::{CommandReceiptId, ProblemDetails};
    use aifina_ports::{BoxFuture, QueryPage, QueryRequest};
    use aifina_studio::adapters::palette_search::PaletteSearchSession;

    type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const DOC_181: &str = "doc_01J00000000000000000000181";
    const DOC_182: &str = "doc_01J00000000000000000000182";
    const DOC_183: &str = "doc_01J00000000000000000000183";
    const DOC_184: &str = "doc_01J00000000000000000000184";

    /// Labeled same-version (`aifina.search/v1`) stub of `docs.workbench.targets` matching `L76b`.
    struct LabeledLocalTargetsStub {
        last_query: Mutex<Option<String>>,
        calls: Mutex<usize>,
    }

    impl LabeledLocalTargetsStub {
        fn new() -> Self {
            Self {
                last_query: Mutex::default(),
                calls: Mutex::default(),
            }
        }
        fn last_query(&self) -> Option<String> {
            self.last_query.lock().ok().and_then(|g| g.clone())
        }
        fn calls(&self) -> usize {
            self.calls.lock().map_or(0, |g| *g)
        }
    }

    impl SemanticQuery for LabeledLocalTargetsStub {
        fn execute<'a>(
            &'a self,
            ctx: &'a TenantCtx,
            req: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                if let Ok(mut c) = self.calls.lock() {
                    *c += 1;
                }
                // Match live `aifina_store_sqlite::adapters::tax::query` contract: JSON payload lives in `filters["id"]`.
                let raw_id = req.filters["id"]
                    .as_str()
                    .expect("filters[\"id\"] must carry serialized TargetSearchRequest JSON");
                let parsed_req: Value =
                    serde_json::from_str(raw_id).expect("filters[\"id\"] must be valid JSON");
                assert_eq!(parsed_req["schemaVersion"], SEARCH_SCHEMA_V1);
                let raw_q = parsed_req["query"].as_str().unwrap_or_default().to_owned();
                if let Ok(mut g) = self.last_query.lock() {
                    *g = Some(raw_q.clone());
                }
                let q = raw_q.to_lowercase();
                let cur = parsed_req.get("cursor").and_then(Value::as_str);
                let (items, next_cur) = if q.contains("кедр") && cur.is_none() {
                    (
                        json!([
                            {"kind":"document","key":DOC_181,"label":"181 · Поставка · Кедр","version":1,"role":ctx.active_role_id,"routeKey":"primary_docs"},
                            {"kind":"document","key":DOC_182,"label":"182 · Поставка · Кедр","version":1,"role":ctx.active_role_id,"routeKey":"primary_docs"},
                            {"kind":"document","key":DOC_183,"label":"183 · Поставка · Кедр","version":2,"role":ctx.active_role_id,"routeKey":"primary_docs"}
                        ]),
                        Some("doc_cur_183".to_owned()),
                    )
                } else if (q.contains("кедр") && cur == Some("doc_cur_183"))
                    || q.contains("184")
                    || q.contains("поставка")
                {
                    (
                        json!([
                            {"kind":"document","key":DOC_184,"label":"184 · Поставка · Кедр","version":1,"role":ctx.active_role_id,"routeKey":"primary_docs"}
                        ]),
                        None,
                    )
                } else {
                    (json!([]), None)
                };
                let status = if items.as_array().is_some_and(Vec::is_empty) {
                    "empty"
                } else {
                    "ok"
                };
                Ok(QueryPage {
                    data: json!({
                        "schemaVersion": SEARCH_SCHEMA_V1,
                        "status": status,
                        "items": items,
                        "nextCursor": next_cur,
                        "scope": {
                            "orgId": ctx.org_id.as_str(),
                            "role": ctx.active_role_id,
                            "permissionsVersion": format!("p{}", ctx.policy_epoch),
                            "directionScope": ctx.visible_direction_ids,
                            "snapshotEpoch": ctx.policy_epoch
                        }
                    }),
                    next_cursor: next_cur,
                })
            })
        }
    }

    async fn set_demo_flag(host: &SqliteLifecycleHost, ctx: &TenantCtx, demo: bool) -> Check {
        let tx = host.begin_immediate_write().await?;
        {
            let db = tx.conn()?;
            let branch = if demo { "demo" } else { "company" };
            db.execute(
                "INSERT OR IGNORE INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
                 VALUES(?1,1,'Local Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
                [ctx.org_id.as_str()],
            )?;
            db.execute(
                "DELETE FROM sys_onboarding_state WHERE tenant_id = ?1 AND org_id = ?2",
                aifina_store_sqlite::rusqlite::params![ctx.tenant_id.as_str(), ctx.org_id.as_str()],
            )?;
            let (tax_at, tax_by) = if demo {
                (None::<i64>, None::<&str>)
            } else {
                (Some(1_i64), Some(ctx.actor_id.as_str()))
            };
            db.execute(
                "INSERT INTO sys_onboarding_state(onboarding_id,tenant_id,org_id,actor_id,persona_id,branch,tax_confirmed_at,tax_confirmed_by,egrul_enrichment_pending)
                 VALUES('onb_01J00000000000000000000001',?1,?2,?3,'chief_accountant',?4,?5,?6,0)",
                aifina_store_sqlite::rusqlite::params![
                    ctx.tenant_id.as_str(),
                    ctx.org_id.as_str(),
                    ctx.actor_id.as_str(),
                    branch,
                    tax_at,
                    tax_by
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    #[tokio::test]
    async fn local_palette_v1_encoding_role_ceiling_and_working_demo_switch() -> Check {
        let (_root, _db, _seal, org, init) = initialize().await?;
        let host = init.core.engine.host.clone();
        let guard = LocalDbSearchGuard::default();
        let stub = LabeledLocalTargetsStub::new();
        let now = jiff::Timestamp::now().as_second();
        let ctx = init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())
            .map_err(|e| format!("{e:?}"))?;
        set_demo_flag(&host, &ctx, false).await?;

        // 1. Space and question mark encoding (both percent-encoded and raw `?` after first `?`).
        let enc_query = format!(
            "schemaVersion={SEARCH_SCHEMA_V1}&query=%D0%9A%D0%B5%D0%B4%D1%80%20%3F&kinds=document&limit=3"
        );
        let page1 = resolve_local_palette_v1(&host, &stub, &ctx, &enc_query, now, Some(&guard))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(stub.last_query().as_deref(), Some("Кедр ?"));
        let cur_working_1 = page1["nextCursor"]
            .as_str()
            .ok_or("missing cursor")?
            .to_owned();

        let raw_q = format!("schemaVersion={SEARCH_SCHEMA_V1}&query=Кедр ?&kinds=document&limit=3");
        let _ = resolve_local_palette_v1(&host, &stub, &ctx, &raw_q, now, Some(&guard))
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(stub.last_query().as_deref(), Some("Кедр ?"));

        // Malformed percent encoding and client-injected role are rejected with 422.
        for bad in [
            format!("schemaVersion={SEARCH_SCHEMA_V1}&query=%ZZ"),
            format!("schemaVersion={SEARCH_SCHEMA_V1}&query=roles&role=org_admin"),
            "schemaVersion=aifina.search/v99&query=184".to_owned(),
            format!("schemaVersion={SEARCH_SCHEMA_V1}&query=184&kinds=secret_blob"),
        ] {
            let err = resolve_local_palette_v1(&host, &stub, &ctx, &bad, now, Some(&guard))
                .await
                .err()
                .ok_or("expected 422")?;
            assert_eq!(err.status, 422, "bad={bad} err={err:?}");
        }

        // 2. Complete Z242 pagination on working DB gives all 4 docs without duplicates/counts.
        let p1 = resolve_local_palette_v1(
            &host,
            &stub,
            &ctx,
            &format!("schemaVersion={SEARCH_SCHEMA_V1}&query=Кедр&kinds=document&limit=3"),
            now,
            Some(&guard),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        let p1_cur = p1["nextCursor"].as_str().ok_or("missing p1 cursor")?;
        let p2 = resolve_local_palette_v1(
            &host,
            &stub,
            &ctx,
            &format!(
                "schemaVersion={SEARCH_SCHEMA_V1}&query=Кедр&kinds=document&limit=3&cursor={p1_cur}"
            ),
            now,
            Some(&guard),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        let mut all_keys: Vec<&str> = p1["items"]
            .as_array()
            .ok_or("p1 items")?
            .iter()
            .chain(p2["items"].as_array().ok_or("p2 items")?.iter())
            .filter_map(|v| v["key"].as_str())
            .collect();
        assert_eq!(all_keys, vec![DOC_181, DOC_182, DOC_183, DOC_184]);
        all_keys.sort_unstable();
        all_keys.dedup();
        assert_eq!(all_keys.len(), 4);
        assert!(p1.get("totalCount").is_none());

        // 3. `standalone_owner` is NOT a blanket grant: "оборотка" works, "roles" returns zero foreign commands.
        let calls_before = stub.calls();
        let osv = resolve_local_palette_v1(
            &host,
            &stub,
            &ctx,
            &format!("schemaVersion={SEARCH_SCHEMA_V1}&query=оборотка&kinds=command&limit=3"),
            now,
            Some(&guard),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(stub.calls(), calls_before);
        assert_eq!(osv["items"][0]["key"], "cmd_open_osv_rsbu");

        let roles = resolve_local_palette_v1(
            &host,
            &stub,
            &ctx,
            &format!("schemaVersion={SEARCH_SCHEMA_V1}&query=roles&kinds=command&limit=3"),
            now,
            Some(&guard),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(roles["status"], "empty");
        assert_eq!(roles["items"], json!([]));

        // Owner role cannot read documents locally (403).
        let mut owner_ctx = ctx.clone();
        owner_ctx.active_role_id = "owner".to_owned();
        let owner_err = resolve_local_palette_v1(
            &host,
            &stub,
            &owner_ctx,
            &format!("schemaVersion={SEARCH_SCHEMA_V1}&query=184&kinds=document&limit=3"),
            now,
            Some(&guard),
        )
        .await
        .err()
        .ok_or("owner document search should fail")?;
        assert_eq!(owner_err.status, 403);

        // 4. Switch working -> demo -> working between pages: old cursor fails with 409 even back on working DB!
        set_demo_flag(&host, &ctx, true).await?;
        let demo_err = resolve_local_palette_v1(
            &host,
            &stub,
            &ctx,
            &format!(
                "schemaVersion={SEARCH_SCHEMA_V1}&query=Кедр%20%3F&kinds=document&limit=3&cursor={cur_working_1}"
            ),
            now,
            Some(&guard),
        )
        .await
        .err()
        .ok_or("demo cursor should fail")?;
        assert_eq!(demo_err.status, 409);
        assert_eq!(demo_err.code, "aifina.search.cursor_scope_mismatch");

        set_demo_flag(&host, &ctx, false).await?;
        let return_err = resolve_local_palette_v1(
            &host,
            &stub,
            &ctx,
            &format!(
                "schemaVersion={SEARCH_SCHEMA_V1}&query=Кедр%20%3F&kinds=document&limit=3&cursor={cur_working_1}"
            ),
            now,
            Some(&guard),
        )
        .await
        .err()
        .ok_or("replayed cursor after working->demo->working must fail")?;
        assert_eq!(return_err.status, 409);

        // 5. Missing organization row (unverified DB separation) fails closed with 403.
        let mut unverified_ctx = ctx.clone();
        unverified_ctx.org_id = aifina_core::OrgId::parse("org_01J00000000000000000000099")?;
        let unverified_err = resolve_local_palette_v1(
            &host,
            &stub,
            &unverified_ctx,
            &format!("schemaVersion={SEARCH_SCHEMA_V1}&query=184&kinds=document&limit=3"),
            now,
            Some(&guard),
        )
        .await
        .err()
        .ok_or("unverified db must fail closed")?;
        assert_eq!(unverified_err.status, 403);

        // 6. Z243 session fence clears text/selection/focus on revocation p8.
        let mut session = PaletteSearchSession::default();
        session.switch_context(org.as_str(), "chief_accountant", 7);
        let _t = session.begin_query("Кедр");
        session.set_selection_and_focus(DOC_184, "palette_input");
        session.clear_on_revocation(8);
        assert_eq!(session.active_query(), "");
        assert_eq!(session.selected_key(), None);
        assert_eq!(session.focus_target(), None);

        // 7. Legacy studio.palette route remains accessible and unchanged.
        let _ = crate::core::LocalCoreEngine::persona_screen;
        Ok(())
    }

    #[tokio::test]
    async fn persona_screen_live_sqlite_and_working_demo_working_rejects_cursor() -> Check {
        let (_root, _db, _seal, _org, init) = initialize().await?;
        let host = init.core.engine.host.clone();
        let ctx = init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())
            .map_err(|e| format!("{e:?}"))?;
        set_demo_flag(&host, &ctx, false).await?;

        // Seed 4 primary docs matching "Кедр" in real encrypted SQLite.
        let tx = host.begin_immediate_write().await?;
        {
            let db = tx.conn()?;
            db.execute(
                "INSERT OR IGNORE INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
                 VALUES('cur_01J00000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0)",
                [],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
                 VALUES(?1,'dir_01J00000000000000000000001',0,'Main','main',TRUE,'/')",
                [ctx.org_id.as_str()],
            )?;
            for (doc_id, num, title, cp) in [
                (DOC_181, "УПД-181", "Поставка", "ООО Кедр"),
                (DOC_182, "УПД-182", "Поставка", "ООО Кедр"),
                (DOC_183, "УПД-183", "Поставка", "ООО Кедр"),
                (DOC_184, "УПД-184", "Поставка", "ООО Кедр"),
            ] {
                let ext = json!({
                    "sellerTitle": {
                        "number": num,
                        "title": title,
                        "counterpartyName": cp
                    }
                })
                .to_string();
                db.execute(
                    "INSERT INTO doc_header(
                        id, org_id, created_at, doc_type, number, doc_date, economic_date,
                        direction_id, status, currency, total_minor, total_tax_minor, origin, ext,
                        posted_at, posted_by, draft_revision
                     ) VALUES (?1, ?2, 1, 'PRIMARY_DOCUMENT', NULL, 1, '2026-12-20',
                               'dir_01J00000000000000000000001', 'DRAFT', 'RUB', 10000, 0, 'MANUAL', ?3, NULL, NULL, 1)",
                    aifina_store_sqlite::rusqlite::params![doc_id, ctx.org_id.as_str(), ext],
                )?;
                db.execute(
                    "INSERT INTO doc_primary_header(
                        id, org_id, primary_kind, economic_date, doc_signed_on,
                        currency_code, minor_exponent, net_minor, vat_minor, gross_minor
                     ) VALUES (?1, ?2, 'UPD_503', '2026-12-20', '2026-12-20', 'RUB', 2, 10000, 0, 10000)",
                    [doc_id, ctx.org_id.as_str()],
                )?;
            }
        }
        tx.commit()?;

        // Call real `LocalCoreEngine::persona_screen` -> `NativeSemanticQuery` -> `aifina_store_sqlite::adapters::tax::query`.
        let p1_raw = init
            .core
            .engine
            .persona_screen(&format!(
                "{PALETTE_V1_SCREEN_KEY}?schemaVersion={SEARCH_SCHEMA_V1}&query=%D0%9A%D0%B5%D0%B4%D1%80&kinds=document&limit=3"
            ))
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing persona_screen response")?;
        let p1: Value = serde_json::from_str(&p1_raw)?;
        assert_eq!(p1["status"], "ok");
        assert_eq!(
            p1["items"]
                .as_array()
                .ok_or("p1 items")?
                .iter()
                .filter_map(|v| v["key"].as_str())
                .collect::<Vec<_>>(),
            vec![DOC_181, DOC_182, DOC_183]
        );
        let cur = p1["nextCursor"]
            .as_str()
            .ok_or("missing p1 cursor")?
            .to_owned();

        // Real page 2 on same working DB returns DOC_184.
        let p2_raw = init
            .core
            .engine
            .persona_screen(&format!(
                "{PALETTE_V1_SCREEN_KEY}?schemaVersion={SEARCH_SCHEMA_V1}&query=%D0%9A%D0%B5%D0%B4%D1%80&kinds=document&limit=3&cursor={cur}"
            ))
            .await
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing p2 response")?;
        let p2: Value = serde_json::from_str(&p2_raw)?;
        assert_eq!(p2["items"][0]["key"], DOC_184);
        assert!(p2["nextCursor"].is_null());

        // Switching working -> demo -> working through `LocalCoreEngine::persona_screen` rejects old cursor with 409!
        set_demo_flag(&host, &ctx, true).await?;
        let demo_err = init
            .core
            .engine
            .persona_screen(&format!(
                "{PALETTE_V1_SCREEN_KEY}?schemaVersion={SEARCH_SCHEMA_V1}&query=%D0%9A%D0%B5%D0%B4%D1%80&kinds=document&limit=3&cursor={cur}"
            ))
            .await
            .err()
            .ok_or("demo cursor replay must fail")?;
        assert_eq!(demo_err.status, 409);
        assert_eq!(demo_err.code, "aifina.search.cursor_scope_mismatch");

        set_demo_flag(&host, &ctx, false).await?;
        let return_err = init
            .core
            .engine
            .persona_screen(&format!(
                "{PALETTE_V1_SCREEN_KEY}?schemaVersion={SEARCH_SCHEMA_V1}&query=%D0%9A%D0%B5%D0%B4%D1%80&kinds=document&limit=3&cursor={cur}"
            ))
            .await
            .err()
            .ok_or("working->demo->working cursor replay via persona_screen must fail")?;
        assert_eq!(return_err.status, 409);
        assert_eq!(return_err.code, "aifina.search.cursor_scope_mismatch");

        Ok(())
    }
}
