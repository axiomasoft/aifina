use super::*;

struct PreparedPersonPartyWrite {
    party_id: String,
    party_kind: String,
    party_name: String,
    bundle: PreparedSubjectBundle,
    created_at_ms: i64,
}

const MAX_PARTY_MATCH_CANDIDATES: usize = 20;

#[derive(Clone)]
struct PreparedOrgPartyWrite {
    org_id: String,
    party_id: String,
    party_kind: String,
    party_name: String,
    name_sort_key: String,
    dedup_fingerprint: Option<String>,
    confirm_create: bool,
    created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OrgPartyConflict {
    Exact(Vec<PartyMatchCandidate>),
    Candidate(Vec<PartyMatchCandidate>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PartyMatchCandidate {
    party_id: String,
    kind: String,
    name: String,
    dedup_fingerprint: Option<String>,
    match_reason: &'static str,
}

fn normalize_party_name(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn normalize_opt_nonempty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn is_unique_violation_text(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("unique constraint failed")
        || lower.contains("party_fingerprint_uq")
        || lower.contains("duplicate key value violates unique constraint")
        || lower.contains("23505")
}

fn classify_party_candidate(
    row_id: &str,
    row_name: &str,
    row_fp: Option<&str>,
    req_fp: Option<&str>,
    req_norm_name: &str,
    req_party_id: Option<&str>,
    search_norm: Option<&str>,
) -> Option<&'static str> {
    if let (Some(want), Some(have)) = (req_fp, row_fp)
        && !want.is_empty()
        && want == have
    {
        return Some("dedup_fingerprint");
    }
    if let Some(pid) = req_party_id
        && pid == row_id
    {
        return Some("party_id");
    }
    if !req_norm_name.is_empty() && normalize_party_name(row_name) == req_norm_name {
        return Some("normalized_name");
    }
    if let Some(q) = search_norm
        && !q.is_empty()
        && (normalize_party_name(row_name).contains(q) || row_id.to_ascii_lowercase().contains(q))
    {
        return Some("query");
    }
    None
}

fn party_candidates_to_json(candidates: &[PartyMatchCandidate]) -> Value {
    Value::Array(
        candidates
            .iter()
            .map(|c| {
                json!({
                    "partyId": c.party_id,
                    "kind": c.kind,
                    "name": c.name,
                    "dedupFingerprint": c.dedup_fingerprint,
                    "matchReason": c.match_reason,
                })
            })
            .collect(),
    )
}

fn duplicate_conflict_response(
    candidates: &[PartyMatchCandidate],
    exact: bool,
    corr_id: String,
) -> Response<Body> {
    let (code, title, field) = if exact {
        (
            "aifina.party.duplicate_detected",
            "Supplier already registered",
            "/dedupFingerprint",
        )
    } else {
        (
            "aifina.party.duplicate_candidate",
            "Potential duplicate supplier found",
            "/name",
        )
    };
    let summary = candidates
        .iter()
        .map(|c| format!("{} ({}, {})", c.party_id, c.name, c.match_reason))
        .collect::<Vec<_>>()
        .join("; ");
    let violations = candidates
        .iter()
        .map(|c| aifina_core::ProblemViolation {
            field: field.to_owned(),
            code: c.match_reason.to_owned(),
            message: format!("{} · {}", c.party_id, c.name),
        })
        .collect();
    let mut prob =
        ProblemDetails::from_code(code, format!("Matching active party exists: {summary}"))
            .with_status(409)
            .with_violations(violations)
            .with_correlation_id(corr_id);
    prob.title = title.to_owned();
    jcs_problem_response(&prob)
}

fn org_party_conflict_response(conflict: &OrgPartyConflict, corr_id: String) -> Response<Body> {
    match conflict {
        OrgPartyConflict::Exact(candidates) => {
            duplicate_conflict_response(candidates, true, corr_id)
        }
        OrgPartyConflict::Candidate(candidates) => {
            duplicate_conflict_response(candidates, false, corr_id)
        }
    }
}

fn evaluate_org_party_conflict(
    candidates: Vec<PartyMatchCandidate>,
    confirm_create: bool,
) -> Option<OrgPartyConflict> {
    if candidates
        .iter()
        .any(|c| c.match_reason == "dedup_fingerprint")
    {
        return Some(OrgPartyConflict::Exact(candidates));
    }
    if !candidates.is_empty() && !confirm_create {
        return Some(OrgPartyConflict::Candidate(candidates));
    }
    None
}

fn merge_exact_and_fuzzy_candidates(
    exact_rows: Vec<(String, String, String, Option<String>)>,
    fuzzy_rows: impl Iterator<Item = Result<(String, String, String, Option<String>), String>>,
    req_fp: Option<&str>,
    req_norm_name: &str,
    req_party_id: Option<&str>,
    search_norm: Option<&str>,
) -> Result<Vec<PartyMatchCandidate>, String> {
    let mut exact_fp = Vec::new();
    let mut exact_id = Vec::new();
    for (id, kind, name, fp) in exact_rows {
        let Some(reason) = classify_party_candidate(
            &id,
            &name,
            fp.as_deref(),
            req_fp,
            req_norm_name,
            req_party_id,
            search_norm,
        ) else {
            continue;
        };
        let cand = PartyMatchCandidate {
            party_id: id,
            kind,
            name,
            dedup_fingerprint: fp,
            match_reason: reason,
        };
        if reason == "dedup_fingerprint" {
            exact_fp.push(cand);
        } else {
            exact_id.push(cand);
        }
    }
    let mut out = Vec::new();
    for cand in exact_fp.into_iter().chain(exact_id) {
        if !out
            .iter()
            .any(|existing: &PartyMatchCandidate| existing.party_id == cand.party_id)
        {
            out.push(cand);
        }
    }
    if out.len() >= MAX_PARTY_MATCH_CANDIDATES {
        return Ok(out);
    }
    for item in fuzzy_rows {
        let (id, kind, name, fp) = item?;
        if out.iter().any(|existing| existing.party_id == id) {
            continue;
        }
        if let Some(reason) = classify_party_candidate(
            &id,
            &name,
            fp.as_deref(),
            req_fp,
            req_norm_name,
            req_party_id,
            search_norm,
        ) {
            out.push(PartyMatchCandidate {
                party_id: id,
                kind,
                name,
                dedup_fingerprint: fp,
                match_reason: reason,
            });
            if out.len() >= MAX_PARTY_MATCH_CANDIDATES {
                break;
            }
        }
    }
    Ok(out)
}

fn find_sqlite_party_candidates_on_conn(
    conn: &aifina_store_sqlite::rusqlite::Connection,
    org_id: &str,
    req_fp: Option<&str>,
    req_norm_name: &str,
    req_party_id: Option<&str>,
    search_norm: Option<&str>,
) -> Result<Vec<PartyMatchCandidate>, aifina_org::pii_vault::PiiVaultError> {
    let storage_err = |e: String| aifina_org::pii_vault::PiiVaultError::Storage(e);
    let mut exact_rows = Vec::new();
    if req_fp.is_some() || req_party_id.is_some() {
        let mut exact_stmt = conn
            .prepare(
                "SELECT id, kind, name, dedup_fingerprint
                 FROM party_party
                 WHERE org_id = ?1 AND is_active = 1 AND is_folder = 0
                   AND ((?2 IS NOT NULL AND dedup_fingerprint = ?2)
                        OR (?3 IS NOT NULL AND id = ?3))
                 ORDER BY id",
            )
            .map_err(|e| storage_err(e.to_string()))?;
        let mapped = exact_stmt
            .query_map(
                aifina_store_sqlite::rusqlite::params![org_id, req_fp, req_party_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .map_err(|e| storage_err(e.to_string()))?;
        for item in mapped {
            exact_rows.push(item.map_err(|e| storage_err(e.to_string()))?);
        }
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, kind, name, dedup_fingerprint
             FROM party_party
             WHERE org_id = ?1 AND is_active = 1 AND is_folder = 0
             ORDER BY id",
        )
        .map_err(|e| storage_err(e.to_string()))?;
    let rows = stmt
        .query_map(aifina_store_sqlite::rusqlite::params![org_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| storage_err(e.to_string()))?;
    merge_exact_and_fuzzy_candidates(
        exact_rows,
        rows.map(|r| r.map_err(|e| e.to_string())),
        req_fp,
        req_norm_name,
        req_party_id,
        search_norm,
    )
    .map_err(storage_err)
}

async fn find_pg_party_candidates_in_tx(
    tx: &mut aifina_store_pg::TenantTx<'_>,
    org_id: &str,
    req_fp: Option<&str>,
    req_norm_name: &str,
    req_party_id: Option<&str>,
    search_norm: Option<&str>,
) -> Result<Vec<PartyMatchCandidate>, aifina_store_pg::PgStoreError> {
    let mut exact_rows: Vec<(String, String, String, Option<String>)> = Vec::new();
    if req_fp.is_some() || req_party_id.is_some() {
        exact_rows = sqlx::query_as(
            "SELECT id, kind, name, dedup_fingerprint
             FROM public.party_party
             WHERE org_id = $1 AND is_active = TRUE AND is_folder = FALSE
               AND (($2::text IS NOT NULL AND dedup_fingerprint = $2::text)
                    OR ($3::text IS NOT NULL AND id = $3::text))
             ORDER BY id",
        )
        .bind(org_id)
        .bind(req_fp)
        .bind(req_party_id)
        .fetch_all(tx.conn())
        .await
        .map_err(|e| {
            aifina_store_pg::PgStoreError::Backend(format!("party exact lookup failed: {e}"))
        })?;
    }
    let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT id, kind, name, dedup_fingerprint
         FROM public.party_party
         WHERE org_id = $1 AND is_active = TRUE AND is_folder = FALSE
         ORDER BY id",
    )
    .bind(org_id)
    .fetch_all(tx.conn())
    .await
    .map_err(|e| {
        aifina_store_pg::PgStoreError::Backend(format!("party duplicate lookup failed: {e}"))
    })?;
    merge_exact_and_fuzzy_candidates(
        exact_rows,
        rows.into_iter().map(Ok),
        req_fp,
        req_norm_name,
        req_party_id,
        search_norm,
    )
    .map_err(aifina_store_pg::PgStoreError::Backend)
}

async fn find_party_candidates(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    req_fp: Option<&str>,
    req_name: &str,
    req_party_id: Option<&str>,
    search_query: Option<&str>,
) -> Result<Vec<PartyMatchCandidate>, ProblemDetails> {
    let req_norm_name = normalize_party_name(req_name);
    let search_norm = search_query.map(normalize_party_name);
    match state
        .pii_vault
        .store_for_ctx(ctx)
        .map_err(|e| e.to_problem_details())?
    {
        ResolvedPiiVaultStore::Sqlite(sqlite) => {
            let org_id = ctx.org_id.as_str().to_owned();
            let req_fp = req_fp.map(ToOwned::to_owned);
            let req_party_id = req_party_id.map(ToOwned::to_owned);
            sqlite
                .with_conn(|conn| {
                    find_sqlite_party_candidates_on_conn(
                        conn,
                        &org_id,
                        req_fp.as_deref(),
                        &req_norm_name,
                        req_party_id.as_deref(),
                        search_norm.as_deref(),
                    )
                })
                .map_err(|e| e.to_problem_details())
        }
        ResolvedPiiVaultStore::Pg(_) => {
            let Some(router) = state.placement_router.as_ref() else {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "placement router unavailable for party duplicate check",
                )
                .with_status(503));
            };
            let route = router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let prologue = aifina_store_pg::TenantPrologueCtx::from_verified_tenant_ctx(
                ctx,
                route.placement_epoch,
                false,
            )
            .map_err(|e| e.to_problem_details())?;
            let mut tx = aifina_store_pg::TenantTx::begin(
                &route.rw_pool,
                aifina_store_pg::TenantTxPrologue::read(prologue),
            )
            .await
            .map_err(|e| e.to_problem_details())?;
            let out = find_pg_party_candidates_in_tx(
                &mut tx,
                ctx.org_id.as_str(),
                req_fp,
                &req_norm_name,
                req_party_id,
                search_norm.as_deref(),
            )
            .await
            .map_err(|e| e.to_problem_details())?;
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            Ok(out)
        }
    }
}

fn insert_sqlite_org_party_atomic(
    sqlite: &aifina_store_sqlite::pii_vault_sqlite::SqlitePiiVaultStore,
    prep: &PreparedOrgPartyWrite,
) -> Result<Result<(), OrgPartyConflict>, aifina_org::pii_vault::PiiVaultError> {
    aifina_store_sqlite::pii_vault_sqlite::mutations::ensure_org_seeded(sqlite, &prep.org_id)?;
    sqlite.with_conn(|conn| {
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
        let outcome = (|| -> Result<Result<(), OrgPartyConflict>, aifina_org::pii_vault::PiiVaultError> {
            let candidates = find_sqlite_party_candidates_on_conn(
                conn,
                &prep.org_id,
                prep.dedup_fingerprint.as_deref(),
                &prep.name_sort_key,
                Some(&prep.party_id),
                None,
            )?;
            if let Some(conflict) = evaluate_org_party_conflict(candidates, prep.confirm_create) {
                return Ok(Err(conflict));
            }
            if let Err(err) = conn.execute(
                "INSERT INTO party_party
                 (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, dedup_fingerprint)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '{}', 1, 0, '/', ?7)",
                aifina_store_sqlite::rusqlite::params![
                    prep.party_id,
                    prep.org_id,
                    prep.created_at_ms,
                    prep.party_kind,
                    prep.party_name,
                    prep.name_sort_key,
                    prep.dedup_fingerprint,
                ],
            ) {
                let msg = err.to_string();
                if is_unique_violation_text(&msg) {
                    let winners = find_sqlite_party_candidates_on_conn(
                        conn,
                        &prep.org_id,
                        prep.dedup_fingerprint.as_deref(),
                        &prep.name_sort_key,
                        Some(&prep.party_id),
                        None,
                    )?;
                    if !winners.is_empty() {
                        return Ok(Err(OrgPartyConflict::Exact(winners)));
                    }
                }
                return Err(aifina_org::pii_vault::PiiVaultError::Storage(msg));
            }
            Ok(Ok(()))
        })();
        match outcome {
            Ok(Ok(())) => {
                conn.execute_batch("COMMIT")
                    .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                Ok(Ok(()))
            }
            other => {
                let _ = conn.execute_batch("ROLLBACK");
                other
            }
        }
    })
}

async fn insert_pg_org_party_in_tx(
    tx: &mut aifina_store_pg::TenantTx<'_>,
    prep: &PreparedOrgPartyWrite,
) -> Result<Result<(), OrgPartyConflict>, aifina_store_pg::PgStoreError> {
    let lock_key = format!("party_dedup:{}", prep.org_id);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(tx.conn())
        .await
        .map_err(|e| {
            aifina_store_pg::PgStoreError::Backend(format!("party_party lock failed: {e}"))
        })?;
    let candidates = find_pg_party_candidates_in_tx(
        tx,
        &prep.org_id,
        prep.dedup_fingerprint.as_deref(),
        &prep.name_sort_key,
        Some(&prep.party_id),
        None,
    )
    .await?;
    if let Some(conflict) = evaluate_org_party_conflict(candidates, prep.confirm_create) {
        return Ok(Err(conflict));
    }
    sqlx::query(
        "INSERT INTO public.party_party
         (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, dedup_fingerprint)
         VALUES ($1, $2, $3, $4, $5, $6, '{}', TRUE, FALSE, '/', $7)",
    )
    .bind(&prep.party_id)
    .bind(&prep.org_id)
    .bind(prep.created_at_ms)
    .bind(&prep.party_kind)
    .bind(&prep.party_name)
    .bind(&prep.name_sort_key)
    .bind(&prep.dedup_fingerprint)
    .execute(tx.conn())
    .await
    .map_err(|e| aifina_store_pg::PgStoreError::Backend(format!("party_party insert failed: {e}")))?;
    Ok(Ok(()))
}

pub(super) async fn handle_upsert_party(
    State(state): State<Arc<ApiState>>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();

    // Blocker 2 & Major 7 invariant: MOVE raw `piiPayload` out of `pctx.parsed_body` directly
    // (0 extra plaintext clones!) into a drop-zeroizing guard strictly BEFORE CommandBus dispatch
    // so ZERO plaintext PII EVER enters `CommandBus`, `sys_outbox`, or `cmd_receipt`!
    let raw_pii_guard = ZeroizingJsonValueGuard::new(
        pctx.parsed_body
            .as_object_mut()
            .and_then(|obj| obj.remove("piiPayload")),
    );
    let mut payload = std::mem::replace(&mut pctx.parsed_body, Value::Null);

    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("org")
        .to_owned();
    let dedup_fingerprint =
        normalize_opt_nonempty(payload.get("dedupFingerprint").and_then(Value::as_str));
    let confirm_create = payload
        .get("confirmCreate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let check_duplicates = payload
        .get("checkDuplicates")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let match_only = payload
        .get("matchOnly")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let search_query = normalize_opt_nonempty(payload.get("searchQuery").and_then(Value::as_str));
    let supplied = normalize_opt_nonempty(payload.get("partyId").and_then(Value::as_str));
    let party_id = match resolve_id(&state, &pctx, "pty", supplied.as_deref()).await {
        Ok(id) => id,
        Err(response) => return response,
    };

    let should_check_duplicates = match_only || check_duplicates || dedup_fingerprint.is_some();
    if should_check_duplicates {
        let lookup_name = if kind == "person" {
            ""
        } else {
            payload.get("name").and_then(Value::as_str).unwrap_or("")
        };
        let candidates = match find_party_candidates(
            &state,
            &pctx.tenant_ctx,
            dedup_fingerprint.as_deref(),
            lookup_name,
            supplied.as_deref(),
            search_query.as_deref(),
        )
        .await
        {
            Ok(c) => c,
            Err(prob) => {
                drop(raw_pii_guard);
                release_claim_best_effort(&state, &pctx).await;
                return jcs_problem_response(&prob.with_correlation_id(corr_id));
            }
        };
        if match_only {
            drop(raw_pii_guard);
            release_claim_best_effort(&state, &pctx).await;
            let env = SuccessEnvelope {
                data: json!({
                    "matches": party_candidates_to_json(&candidates),
                    "duplicateFound": !candidates.is_empty(),
                    "created": false,
                }),
                meta: ResponseMeta {
                    request_id: corr_id,
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: pctx.tenant_ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            return jcs_json_response(StatusCode::OK, &env, &[]);
        }
        if let Some(conflict) = evaluate_org_party_conflict(candidates, confirm_create) {
            drop(raw_pii_guard);
            release_claim_best_effort(&state, &pctx).await;
            return org_party_conflict_response(&conflict, corr_id);
        }
    }

    let now_secs = current_epoch_secs(&state);
    let now_ms = now_secs.saturating_mul(1000);
    let today_utc = utc_date_from_epoch_secs(now_secs);

    let mut persisted_name = format!("Физлицо #{party_id}");
    let mut subject_id_opt = None;
    let prepared_person_write: Option<Arc<PreparedPersonPartyWrite>> = if kind == "person" {
        let subject_id = match resolve_id(&state, &pctx, "pii", None).await {
            Ok(id) => id,
            Err(response) => return response,
        };
        // Blocker 3 & Major 7 invariant: serialize raw `piiPayload` directly into a `Zeroizing<Vec<u8>>`
        // buffer, strictly partition statutory `CORE_PII` vs operational contacts (`phone`,
        // `mobilePhone`, `email`, `notes`, etc.) using the zeroizing parser, and immediately drop
        // the guarded raw JSON subtree!
        let raw_pii_bytes: Option<Zeroizing<Vec<u8>>> = match raw_pii_guard.as_ref() {
            Some(v) => {
                let mut buf =
                    Zeroizing::new(Vec::with_capacity(estimate_value_json_bytes(v).max(64)));
                if let Err(e) = serde_json::to_writer(&mut *buf, v) {
                    drop(raw_pii_guard);
                    release_claim_best_effort(&state, &pctx).await;
                    let prob = ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("failed to encode person piiPayload: {e}"),
                    )
                    .with_correlation_id(corr_id);
                    return jcs_problem_response(&prob);
                }
                Some(buf)
            }
            None => None,
        };
        drop(raw_pii_guard);

        let (core_bytes, operational_bytes, blind_fields) =
            match partition_person_pii_payload_bytes(raw_pii_bytes.as_deref().map(Vec::as_slice)) {
                Ok(p) => p,
                Err(err) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(
                        &err.to_problem_details().with_correlation_id(corr_id),
                    );
                }
            };
        drop(raw_pii_bytes);

        let bundle = match state.pii_vault.prepare_person_subject_bundle_for_ctx(
            &pctx.tenant_ctx,
            Arc::clone(&state.custody),
            subject_id.clone(),
            Some(party_id.clone()),
            SubjectCategory::GphContractor,
            RetentionBasis::Fz402Nk5y,
            Some("2032-01-01".to_owned()),
            true,
            false,
            core_bytes,
            operational_bytes,
            blind_fields,
            now_ms,
            today_utc,
        ) {
            Ok(b) => b,
            Err(err) => {
                release_claim_best_effort(&state, &pctx).await;
                return jcs_problem_response(
                    &err.to_problem_details().with_correlation_id(corr_id),
                );
            }
        };

        if let Some(obj) = payload.as_object_mut() {
            // Wipe raw person name from the sanitized command payload before overwriting with surrogate.
            if let Some(mut old_name) = obj.remove("name") {
                zeroize_json_value_strings(&mut old_name);
            }
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
            obj.insert("name".to_owned(), Value::String(persisted_name.clone()));
            obj.insert("piiSubjectId".to_owned(), Value::String(subject_id.clone()));
        }
        subject_id_opt = Some(subject_id);
        Some(Arc::new(PreparedPersonPartyWrite {
            party_id: party_id.clone(),
            party_kind: "person".to_owned(),
            party_name: persisted_name.clone(),
            bundle,
            created_at_ms: now_ms,
        }))
    } else {
        drop(raw_pii_guard);
        if let Some(n) = payload.get("name").and_then(Value::as_str) {
            persisted_name = n.to_owned();
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
        }
        None
    };

    let prepared_org_write: Option<Arc<PreparedOrgPartyWrite>> =
        if kind != "person" && (dedup_fingerprint.is_some() || check_duplicates) {
            Some(Arc::new(PreparedOrgPartyWrite {
                org_id: pctx.tenant_ctx.org_id.as_str().to_owned(),
                party_id: party_id.clone(),
                party_kind: kind.clone(),
                party_name: persisted_name.clone(),
                name_sort_key: normalize_party_name(&persisted_name),
                dedup_fingerprint: dedup_fingerprint.clone(),
                confirm_create,
                created_at_ms: now_ms,
            }))
        } else {
            None
        };

    let idem_key = pctx.idempotency_claim.as_ref().map_or_else(
        || format!("idem_party_upsert_{party_id}"),
        |c| c.idempotency_key.clone(),
    );

    // Blocker 2 regression fix:
    // - On PostgreSQL: attach a `PgTx2Hook` inserting `party_party` + `pii_vault_*` inside the
    //   EXACT SAME PostgreSQL TX2 transaction as `sys_outbox` + `cmd_receipt` (`201 Created`).
    //   If either party or vault subject creation fails, PG rolls back the entire transaction
    //   and releases the TX1 lease — NEVER caching a broken `201 Created`!
    // - On standalone SQLite: run CommandBus validation, then atomically persist `party_party` +
    //   `pii_vault_*` in ONE `BEGIN IMMEDIATE` transaction, and ONLY commit the `201 Created`
    //   idempotency receipt AFTER the vault subject is durably persisted!
    let cmd = CommandEnvelope {
        command_key: "org.party.upsert".to_owned(),
        idempotency_key: idem_key,
        payload,
    };
    let sanitized_response_preview = SuccessEnvelope {
        data: json!({
            "partyId": party_id,
            "kind": kind,
            "name": persisted_name,
            "piiSubjectId": subject_id_opt,
        }),
        meta: ResponseMeta {
            request_id: corr_id.clone(),
            cmd_receipt_id: pctx
                .idempotency_claim
                .as_ref()
                .map(|c| c.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    let cached_response_jcs =
        canonicalize_jcs_string(&sanitized_response_preview).unwrap_or_else(|_| "{}".to_owned());

    let pg_conflict_slot: Arc<std::sync::Mutex<Option<OrgPartyConflict>>> =
        Arc::new(std::sync::Mutex::new(None));
    let pg_tx_hook: Option<PgTx2Hook> = if state.pii_vault.is_pg_backed() {
        if let Some(prep) = prepared_person_write.as_ref() {
            let prep_arc = Arc::clone(prep);
            let hook: PgTx2Hook = Arc::new(move |tx| {
                let p = Arc::clone(&prep_arc);
                Box::pin(async move {
                    insert_person_party_and_subject_bundle_in_tx(
                        tx,
                        &p.party_id,
                        &p.party_kind,
                        &p.party_name,
                        &p.bundle.subject,
                        &p.bundle.keys,
                        &p.bundle.ciphers,
                        &p.bundle.blind_indexes,
                        p.created_at_ms,
                    )
                    .await
                })
            });
            Some(hook)
        } else {
            prepared_org_write.as_ref().map(|prep| {
                let prep_arc = Arc::clone(prep);
                let slot = Arc::clone(&pg_conflict_slot);
                let hook: PgTx2Hook = Arc::new(move |tx| {
                    let p = Arc::clone(&prep_arc);
                    let slot = Arc::clone(&slot);
                    Box::pin(async move {
                        match insert_pg_org_party_in_tx(tx, &p).await? {
                            Ok(()) => Ok(()),
                            Err(conflict) => {
                                if let Ok(mut guard) = slot.lock() {
                                    *guard = Some(conflict);
                                }
                                Err(aifina_store_pg::PgStoreError::Backend(
                                    "party_duplicate_conflict".to_owned(),
                                ))
                            }
                        }
                    })
                });
                hook
            })
        }
    } else {
        None
    };

    let receipt = if let Some(claim) = pctx.idempotency_claim.as_ref() {
        if state.placement_router.is_some() {
            let bridge = HttpTx2Bridge::new(
                pctx.tenant_ctx.org_id.as_str().to_owned(),
                claim.idempotency_key.clone(),
                claim.lease_token.clone(),
                i32::from(StatusCode::CREATED.as_u16()),
                cached_response_jcs.clone(),
                pctx.held_shared_pod_permit,
                pg_tx_hook,
            );
            match with_http_tx2_bridge(
                bridge.clone(),
                with_human_proof_ctx(
                    pctx.human_actor_proof.clone(),
                    state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
                ),
            )
            .await
            {
                Ok(r) => r,
                Err(prob) => {
                    if !aifina_core::is_problem_code(&prob.code, "aifina.sys.placement_fenced")
                        && bridge.take_committed().is_none()
                    {
                        release_claim_best_effort(&state, &pctx).await;
                    }
                    if let Some(conflict) = pg_conflict_slot.lock().ok().and_then(|mut g| g.take())
                    {
                        return org_party_conflict_response(&conflict, corr_id);
                    }
                    if is_unique_violation_text(&prob.detail)
                        && let Some(ref prep) = prepared_org_write
                        && let Ok(winners) = find_party_candidates(
                            &state,
                            &pctx.tenant_ctx,
                            prep.dedup_fingerprint.as_deref(),
                            &prep.party_name,
                            Some(&prep.party_id),
                            None,
                        )
                        .await
                        && !winners.is_empty()
                    {
                        return duplicate_conflict_response(&winners, true, corr_id);
                    }
                    return jcs_problem_response(&prob.with_correlation_id(corr_id));
                }
            }
        } else {
            match with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
            )
            .await
            {
                Ok(r) => r,
                Err(prob) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(&prob.with_correlation_id(corr_id));
                }
            }
        }
    } else if let Some(hook) = pg_tx_hook {
        match with_pg_tx_hook(
            hook,
            with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
            ),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => {
                if let Some(conflict) = pg_conflict_slot.lock().ok().and_then(|mut g| g.take()) {
                    return org_party_conflict_response(&conflict, corr_id);
                }
                return jcs_problem_response(&prob.with_correlation_id(corr_id));
            }
        }
    } else {
        match with_human_proof_ctx(
            pctx.human_actor_proof.clone(),
            state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => return jcs_problem_response(&prob.with_correlation_id(corr_id)),
        }
    };

    // Standalone SQLite path: persist party + vault subject atomically BEFORE committing the
    // in-memory `201 Created` idempotency receipt!
    if !state.pii_vault.is_pg_backed() {
        if let Some(ref prep) = prepared_person_write
            && let Err(err) = state
                .pii_vault
                .insert_sqlite_person_party_and_subject_bundle(
                    &pctx.tenant_ctx,
                    &prep.party_id,
                    &prep.party_kind,
                    &prep.party_name,
                    &prep.bundle,
                    prep.created_at_ms,
                )
        {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }
        if let Some(ref prep) = prepared_org_write
            && let Ok(ResolvedPiiVaultStore::Sqlite(sqlite)) =
                state.pii_vault.store_for_ctx(&pctx.tenant_ctx)
        {
            match insert_sqlite_org_party_atomic(&sqlite, prep) {
                Ok(Ok(())) => {}
                Ok(Err(conflict)) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return org_party_conflict_response(&conflict, corr_id);
                }
                Err(err) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(
                        &err.to_problem_details().with_correlation_id(corr_id),
                    );
                }
            }
        }
        if let Some(claim) = pctx.idempotency_claim.as_ref()
            && state.placement_router.is_none()
        {
            let _ = state.idempotency.commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                StoredReceiptOutcome::UnaryJson {
                    status_code: StatusCode::CREATED.as_u16(),
                    cached_response_jcs,
                },
            );
        }
    }

    let env = SuccessEnvelope {
        data: json!({
            "partyId": party_id,
            "kind": kind,
            "name": persisted_name,
            "piiSubjectId": subject_id_opt,
        }),
        meta: ResponseMeta {
            request_id: corr_id,
            cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
            idempotency_replayed: receipt.idempotency_replayed,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    jcs_json_response(StatusCode::CREATED, &env, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServerPiiVaultStore;
    use crate::router::{ApiConfig, BearerSession, build_router};
    use aifina_core::{ActorId, OrgId, SessionId, TenantId};
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use std::str::FromStr;
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    fn test_state_with_sqlite() -> (Arc<ApiState>, OrgId, OrgId) {
        let state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        let tenant_id = TenantId::from_str("ten_01J00000000000000000000001").unwrap();
        let org_a = OrgId::from_str("org_01J0000000000000000000000A").unwrap();
        let org_b = OrgId::from_str("org_01J0000000000000000000000B").unwrap();
        let actor_a1 = ActorId::from_str("usr_01J000000000000000000000A1").unwrap();
        let actor_a2 = ActorId::from_str("usr_01J000000000000000000000A2").unwrap();
        let actor_b1 = ActorId::from_str("usr_01J000000000000000000000B1").unwrap();
        let now = current_epoch_secs(&state);

        // Enforce the production partial unique index on (org_id, dedup_fingerprint).
        if let Ok(ResolvedPiiVaultStore::Sqlite(sqlite)) =
            state.pii_vault.store_for_ctx(&aifina_core::TenantCtx {
                tenant_id: tenant_id.clone(),
                org_id: org_a.clone(),
                actor_id: actor_a1.clone(),
                actor_kind: ActorKind::Human,
                session_id: SessionId::from_str("ses_01J000000000000000000000A1").unwrap(),
                active_role_id: "chief_accountant".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                correlation_id: aifina_core::CommandReceiptId::generate(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                operational_unit_id: None,
                scope_attrs: Default::default(),
            })
        {
            sqlite
                .with_conn(|conn| {
                    conn.execute_batch(
                        "CREATE UNIQUE INDEX IF NOT EXISTS party_fingerprint_uq
                         ON party_party(org_id, dedup_fingerprint)
                         WHERE dedup_fingerprint IS NOT NULL;",
                    )
                    .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                    Ok(())
                })
                .unwrap();
        }

        state.set_entitlement_mode(&org_a, aifina_ports::EntitlementMode::Active);
        state.set_entitlement_mode(&org_b, aifina_ports::EntitlementMode::Active);
        for (tok, org, actor, ses) in [
            (
                "tok_a1",
                &org_a,
                &actor_a1,
                "ses_01J000000000000000000000A1",
            ),
            (
                "tok_a2",
                &org_a,
                &actor_a2,
                "ses_01J000000000000000000000A2",
            ),
            (
                "tok_b1",
                &org_b,
                &actor_b1,
                "ses_01J000000000000000000000B1",
            ),
        ] {
            state
                .authz
                .grant_role(
                    aifina_authz::UserRoleAssignment {
                        id: SessionId::generate().to_string(),
                        org_id: org.clone(),
                        user_id: actor.to_string(),
                        role_id: aifina_authz::PersonaId::ChiefAccountant
                            .builtin_role_key()
                            .into(),
                        valid_from_secs: now - 60,
                        valid_to_secs: None,
                        granted_by: actor.to_string(),
                        grant_reason: "test".to_owned(),
                    },
                    aifina_authz::SodGovernanceMode::SoloFasttrack,
                )
                .unwrap();
            state.register_bearer_session(
                tok,
                BearerSession {
                    tenant_id: tenant_id.clone(),
                    org_id: org.clone(),
                    actor_id: actor.clone(),
                    actor_kind: ActorKind::Human,
                    session_id: SessionId::from_str(ses).unwrap(),
                    active_role_id: "chief_accountant".to_owned(),
                    policy_epoch: 1,
                    staff_epoch: 1,
                    visible_direction_ids: "*".to_owned(),
                    read_sensitive: true,
                },
            );
        }
        (Arc::new(state), org_a, org_b)
    }

    async fn post_party(
        app: &axum::Router,
        token: &str,
        idem_key: &str,
        body: Value,
    ) -> (StatusCode, Value, Option<String>) {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/org/parties")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .header("idempotency-key", idem_key)
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let replayed = resp
            .headers()
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json, replayed)
    }

    fn count_org_parties(state: &ApiState, org: &OrgId) -> i64 {
        let ServerPiiVaultStore::Sqlite(sqlite) = state.pii_vault.current_store().unwrap() else {
            panic!("expected sqlite test store");
        };
        sqlite
            .with_conn(|conn| {
                let n: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM party_party WHERE org_id = ?1",
                        aifina_store_sqlite::rusqlite::params![org.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                Ok(n)
            })
            .unwrap()
    }

    #[test]
    fn normalize_and_classify_supplier_candidates() {
        assert_eq!(normalize_party_name("  ООО   «Ромашка»\t"), "ооо «ромашка»");
        assert_eq!(
            classify_party_candidate(
                "pty_1",
                "ООО «Ромашка»",
                Some("ru.inn:7707083893"),
                Some("ru.inn:7707083893"),
                "другое имя",
                None,
                None,
            ),
            Some("dedup_fingerprint")
        );
        assert_eq!(
            classify_party_candidate(
                "pty_1",
                "  ООО   «Ромашка» ",
                None,
                None,
                "ооо «ромашка»",
                None,
                None,
            ),
            Some("normalized_name")
        );
        assert_eq!(
            classify_party_candidate("pty_1", "ООО «Бета»", None, None, "ооо «альфа»", None, None),
            None
        );
    }

    #[tokio::test]
    async fn supplier_dedup_race_confirmation_replay_and_cross_org_isolation() {
        let (state, org_a, org_b) = test_state_with_sqlite();
        let app = build_router(Arc::clone(&state));

        // 0. Legacy call without duplicate flags remains backward compatible.
        let (st_legacy, _, _) = post_party(
            &app,
            "tok_a1",
            "idem_legacy_party_0001",
            json!({"partyId": "pty_01J00000000000000000000001", "kind": "org", "name": "Легаси Поставщик"}),
        )
        .await;
        assert_eq!(st_legacy, StatusCode::CREATED);

        // 1. matchOnly finds no supplier in empty catalog and performs 0 writes.
        let (st_m0, j_m0, _) = post_party(
            &app,
            "tok_a1",
            "idem_match_only_0001",
            json!({
                "kind": "org",
                "name": "ООО «Север»",
                "dedupFingerprint": "ru.inn:7707083893",
                "matchOnly": true
            }),
        )
        .await;
        assert_eq!(st_m0, StatusCode::OK, "body={j_m0}");
        assert_eq!(j_m0["data"]["duplicateFound"], false);
        assert_eq!(j_m0["data"]["created"], false);
        assert_eq!(count_org_parties(&state, &org_a), 0);

        // 2. Employee B creates supplier first (K3 race winner).
        let (st_b, j_b, _) = post_party(
            &app,
            "tok_a2",
            "idem_race_winner_0001",
            json!({
                "partyId": "pty_01J00000000000000000000010",
                "kind": "org",
                "name": "ООО «Север»",
                "dedupFingerprint": "ru.inn:7707083893",
                "checkDuplicates": true
            }),
        )
        .await;
        assert_eq!(st_b, StatusCode::CREATED, "body={j_b}");
        assert_eq!(count_org_parties(&state, &org_a), 1);

        // 3. Employee A tries to create same dedupFingerprint (even with confirmCreate: true) -> 409 duplicate_detected.
        let (st_dup, j_dup, _) = post_party(
            &app,
            "tok_a1",
            "idem_race_loser_0001",
            json!({
                "partyId": "pty_01J00000000000000000000011",
                "kind": "org",
                "name": "ООО Север",
                "dedupFingerprint": "ru.inn:7707083893",
                "confirmCreate": true
            }),
        )
        .await;
        assert_eq!(st_dup, StatusCode::CONFLICT, "body={j_dup}");
        assert_eq!(j_dup["code"], "aifina.party.duplicate_detected");
        assert!(
            j_dup["violations"][0]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("pty_01J00000000000000000000010"),
            "must expose winning supplier id: {j_dup}"
        );
        assert_eq!(count_org_parties(&state, &org_a), 1);

        // 4. Interrupted response replay returns original 201 with X-Idempotency-Replayed: true and NO duplicate.
        let (st_rep, j_rep, replayed_hdr) = post_party(
            &app,
            "tok_a2",
            "idem_race_winner_0001",
            json!({
                "partyId": "pty_01J00000000000000000000010",
                "kind": "org",
                "name": "ООО «Север»",
                "dedupFingerprint": "ru.inn:7707083893",
                "checkDuplicates": true
            }),
        )
        .await;
        assert_eq!(st_rep, StatusCode::CREATED, "body={j_rep}");
        assert_eq!(j_rep["data"]["partyId"], "pty_01J00000000000000000000010");
        assert_eq!(replayed_hdr.as_deref(), Some("true"));
        assert_eq!(count_org_parties(&state, &org_a), 1);

        // 5. Disputed normalized_name match blocks without confirmCreate, succeeds once confirmed.
        let (st_cand, j_cand, _) = post_party(
            &app,
            "tok_a1",
            "idem_name_unconfirmed_01",
            json!({
                "partyId": "pty_01J00000000000000000000012",
                "kind": "org",
                "name": "  ооо   «север» ",
                "checkDuplicates": true
            }),
        )
        .await;
        assert_eq!(st_cand, StatusCode::CONFLICT, "body={j_cand}");
        assert_eq!(j_cand["code"], "aifina.party.duplicate_candidate");
        assert_eq!(count_org_parties(&state, &org_a), 1);

        let (st_ok2, j_ok2, _) = post_party(
            &app,
            "tok_a1",
            "idem_name_confirmed_01",
            json!({
                "partyId": "pty_01J00000000000000000000012",
                "kind": "org",
                "name": "  ооо   «север» ",
                "checkDuplicates": true,
                "confirmCreate": true
            }),
        )
        .await;
        assert_eq!(st_ok2, StatusCode::CREATED, "body={j_ok2}");
        assert_eq!(count_org_parties(&state, &org_a), 2);

        // 6. Cross-org isolation: org_B does NOT see or collide with org_A's supplier.
        let (st_orgb_match, j_orgb_match, _) = post_party(
            &app,
            "tok_b1",
            "idem_orgb_match_0001",
            json!({
                "kind": "org",
                "name": "ООО «Север»",
                "dedupFingerprint": "ru.inn:7707083893",
                "matchOnly": true
            }),
        )
        .await;
        assert_eq!(st_orgb_match, StatusCode::OK, "body={j_orgb_match}");
        assert_eq!(j_orgb_match["data"]["duplicateFound"], false);

        let (st_orgb_create, j_orgb_create, _) = post_party(
            &app,
            "tok_b1",
            "idem_orgb_create_0001",
            json!({
                "partyId": "pty_01J000000000000000000000B1",
                "kind": "org",
                "name": "ООО «Север»",
                "dedupFingerprint": "ru.inn:7707083893",
                "checkDuplicates": true
            }),
        )
        .await;
        assert_eq!(st_orgb_create, StatusCode::CREATED, "body={j_orgb_create}");
        assert_eq!(count_org_parties(&state, &org_b), 1);
        assert_eq!(count_org_parties(&state, &org_a), 2);
    }

    #[tokio::test]
    async fn concurrent_name_only_dedup_prevents_second_card_until_confirmed_and_preserves_replay()
    {
        let (state, org_a, _) = test_state_with_sqlite();
        let app = build_router(Arc::clone(&state));

        // 1. Concurrent registration with identical normalized name, NO dedupFingerprint, distinct keys.
        let body_a1 = json!({
            "partyId": "pty_01J00000000000000000000101",
            "kind": "org",
            "name": "ООО «Гранит»",
            "checkDuplicates": true
        });
        let body_a2 = json!({
            "partyId": "pty_01J00000000000000000000102",
            "kind": "org",
            "name": "  ооо   «гранит» ",
            "checkDuplicates": true
        });
        let (r1, r2) = tokio::join!(
            post_party(&app, "tok_a1", "idem_name_race_0001", body_a1.clone()),
            post_party(&app, "tok_a2", "idem_name_race_0002", body_a2.clone()),
        );
        let (winner, loser) = if r1.0 == StatusCode::CREATED {
            (r1, r2)
        } else {
            (r2, r1)
        };
        assert_eq!(
            winner.0,
            StatusCode::CREATED,
            "winner={:?} loser={:?}",
            winner.1,
            loser.1
        );
        let winner_id = winner.1["data"]["partyId"].as_str().unwrap().to_owned();
        let winner_key = if winner_id.ends_with("101") {
            "idem_name_race_0001"
        } else {
            "idem_name_race_0002"
        };
        let winner_tok = if winner_id.ends_with("101") {
            "tok_a1"
        } else {
            "tok_a2"
        };
        let winner_body = if winner_id.ends_with("101") {
            body_a1
        } else {
            body_a2
        };

        assert_eq!(loser.0, StatusCode::CONFLICT, "loser={}", loser.1);
        assert_eq!(loser.1["code"], "aifina.party.duplicate_candidate");
        assert!(
            loser.1["violations"][0]["message"]
                .as_str()
                .unwrap_or_default()
                .contains(&winner_id),
            "expected winner id {winner_id} in conflict: {}",
            loser.1
        );
        assert_eq!(count_org_parties(&state, &org_a), 1);

        // 2. Direct atomic TOCTOU check: even if pre-check saw 0 rows, BEGIN IMMEDIATE rejects loser.
        let ServerPiiVaultStore::Sqlite(sqlite) = state.pii_vault.current_store().unwrap() else {
            panic!("expected sqlite test store");
        };
        let stale_loser = PreparedOrgPartyWrite {
            org_id: org_a.as_str().to_owned(),
            party_id: "pty_01J00000000000000000000103".to_owned(),
            party_kind: "org".to_owned(),
            party_name: "ооо «гранит»".to_owned(),
            name_sort_key: normalize_party_name("ооо «гранит»"),
            dedup_fingerprint: None,
            confirm_create: false,
            created_at_ms: 1_700_000_000_000,
        };
        let atomic_res = insert_sqlite_org_party_atomic(&sqlite, &stale_loser).unwrap();
        match atomic_res {
            Err(OrgPartyConflict::Candidate(cands)) => {
                assert_eq!(cands[0].party_id, winner_id);
                assert_eq!(cands[0].match_reason, "normalized_name");
            }
            other => panic!("expected Candidate conflict from atomic check, got {other:?}"),
        }
        assert_eq!(count_org_parties(&state, &org_a), 1);

        // 3. Replay of winner's idempotency key returns frozen 201 with X-Idempotency-Replayed: true.
        let (st_rep, j_rep, replayed) = post_party(&app, winner_tok, winner_key, winner_body).await;
        assert_eq!(st_rep, StatusCode::CREATED, "body={j_rep}");
        assert_eq!(j_rep["data"]["partyId"], winner_id);
        assert_eq!(replayed.as_deref(), Some("true"));
        assert_eq!(count_org_parties(&state, &org_a), 1);

        // 4. Explicit confirmation with a new key creates the second card.
        let (st_conf, j_conf, _) = post_party(
            &app,
            "tok_a2",
            "idem_name_race_confirm_01",
            json!({
                "partyId": "pty_01J00000000000000000000104",
                "kind": "org",
                "name": "  ооо   «гранит» ",
                "checkDuplicates": true,
                "confirmCreate": true
            }),
        )
        .await;
        assert_eq!(st_conf, StatusCode::CREATED, "body={j_conf}");
        assert_eq!(count_org_parties(&state, &org_a), 2);
    }

    #[tokio::test]
    async fn exact_fingerprint_and_party_id_match_beyond_twenty_same_name_candidates() {
        let (state, org_a, _) = test_state_with_sqlite();
        let app = build_router(Arc::clone(&state));
        let ServerPiiVaultStore::Sqlite(sqlite) = state.pii_vault.current_store().unwrap() else {
            panic!("expected sqlite test store");
        };
        aifina_store_sqlite::pii_vault_sqlite::mutations::ensure_org_seeded(
            &sqlite,
            org_a.as_str(),
        )
        .unwrap();

        // Seed 20 same-name candidates BEFORE row #21 carrying the exact dedup_fingerprint.
        sqlite
            .with_conn(|conn| {
                for idx in 1..=20u32 {
                    let id = format!("pty_01J0000000000000000000{idx:04}");
                    conn.execute(
                        "INSERT INTO party_party
                         (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, dedup_fingerprint)
                         VALUES (?1, ?2, 1000, 'org', 'ООО «Повтор»', 'ооо «повтор»', '{}', 1, 0, '/', NULL)",
                        aifina_store_sqlite::rusqlite::params![id, org_a.as_str()],
                    )
                    .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                }
                conn.execute(
                    "INSERT INTO party_party
                     (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, dedup_fingerprint)
                     VALUES ('pty_01J00000000000000000000021', ?1, 1000, 'org', 'ООО «Повтор»', 'ооо «повтор»', '{}', 1, 0, '/', 'ru.inn:7707999021')",
                    aifina_store_sqlite::rusqlite::params![org_a.as_str()],
                )
                .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))?;
                Ok(())
            })
            .unwrap();
        assert_eq!(count_org_parties(&state, &org_a), 21);

        // 1. matchOnly by dedupFingerprint finds row #21 FIRST with matchReason=dedup_fingerprint (0 writes).
        let (st_fp, j_fp, _) = post_party(
            &app,
            "tok_a1",
            "idem_exact_fp_21_0001",
            json!({
                "kind": "org",
                "name": "ООО «Повтор»",
                "dedupFingerprint": "ru.inn:7707999021",
                "matchOnly": true
            }),
        )
        .await;
        assert_eq!(st_fp, StatusCode::OK, "body={j_fp}");
        assert_eq!(j_fp["data"]["duplicateFound"], true);
        assert_eq!(
            j_fp["data"]["matches"][0]["partyId"],
            "pty_01J00000000000000000000021"
        );
        assert_eq!(
            j_fp["data"]["matches"][0]["matchReason"],
            "dedup_fingerprint"
        );
        assert_eq!(
            j_fp["data"]["matches"].as_array().unwrap().len(),
            MAX_PARTY_MATCH_CANDIDATES
        );
        assert_eq!(count_org_parties(&state, &org_a), 21);

        // 2. matchOnly by partyId finds row #21 FIRST with matchReason=party_id.
        let (st_pid, j_pid, _) = post_party(
            &app,
            "tok_a1",
            "idem_exact_pid_21_0001",
            json!({
                "partyId": "pty_01J00000000000000000000021",
                "kind": "org",
                "name": "ООО «Повтор»",
                "matchOnly": true
            }),
        )
        .await;
        assert_eq!(st_pid, StatusCode::OK, "body={j_pid}");
        assert_eq!(
            j_pid["data"]["matches"][0]["partyId"],
            "pty_01J00000000000000000000021"
        );
        assert_eq!(j_pid["data"]["matches"][0]["matchReason"], "party_id");

        // 3. Create with exact fingerprint (even with confirmCreate: true) is blocked with row #21.
        let (st_dup, j_dup, _) = post_party(
            &app,
            "tok_a1",
            "idem_exact_create_21_0001",
            json!({
                "partyId": "pty_01J00000000000000000000099",
                "kind": "org",
                "name": "ООО «Повтор»",
                "dedupFingerprint": "ru.inn:7707999021",
                "confirmCreate": true
            }),
        )
        .await;
        assert_eq!(st_dup, StatusCode::CONFLICT, "body={j_dup}");
        assert_eq!(j_dup["code"], "aifina.party.duplicate_detected");
        assert!(
            j_dup["violations"][0]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("pty_01J00000000000000000000021"),
            "must return row #21: {j_dup}"
        );
        assert_eq!(count_org_parties(&state, &org_a), 21);
    }
}
