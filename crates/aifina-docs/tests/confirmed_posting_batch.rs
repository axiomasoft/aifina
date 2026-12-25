//! Real SQLite verification for confirmed posting batch contracts and sealed-group guard.
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_docs::storage::{
    SealedPostTarget, post_requiring_sealed_group,
    posting_batch::{
        ConfirmedDocEntry, ConfirmedPostingBatch, compute_batch_digest, is_period_lock_error,
        require_document_post_ability,
    },
    require_sealed_group,
};
use aifina_ledger::{
    domain::{
        balance::{Movement, Resource},
        documents::{Correction, Draft, Line, revision_conflict},
        journal::PostingGroup,
        posting::PostingLine,
    },
    ports::DocumentRepository,
};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{Connection, OptionalExtension, params},
};

/// Minimal SQLite `DocumentRepository` exercising the real `doc_header` and `sys_doc_sequence` tables.
struct SqliteDocRepo<'a> {
    conn: &'a Connection,
    ctx: &'a TenantCtx,
}

fn sqlite_err(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string()).with_status(500)
}

impl DocumentRepository for SqliteDocRepo<'_> {
    async fn create(&mut self, draft: &Draft) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                "INSERT INTO doc_header(org_id,id,doc_type,economic_date,currency,direction_id,created_at,doc_date,status,total_minor,total_tax_minor,origin,ext,draft_revision)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?7,'DRAFT',0,0,'NATIVE','{}',0)",
                params![
                    self.ctx.org_id.as_str(),
                    draft.doc_id.as_str(),
                    draft.doc_type.as_str(),
                    draft.economic_date.to_string(),
                    draft.currency.as_str(),
                    draft.direction_id.as_str(),
                    NOW_MS,
                ],
            )
            .map_err(sqlite_err)?;
        Ok(())
    }
    async fn lock_draft(
        &mut self,
        id: &DocumentId,
        revision: i64,
    ) -> Result<(String, BusinessDate, CurrencyCode), ProblemDetails> {
        let row: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT doc_type, economic_date, currency FROM doc_header
                 WHERE org_id=?1 AND id=?2 AND status='DRAFT' AND draft_revision=?3",
                params![self.ctx.org_id.as_str(), id.as_str(), revision],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        let (kind, d, c) = row.ok_or_else(revision_conflict)?;
        Ok((
            kind,
            BusinessDate::parse(&d).map_err(sqlite_err)?,
            CurrencyCode::parse(&c).map_err(sqlite_err)?,
        ))
    }
    async fn insert_line(&mut self, _id: &DocumentId, _line: &Line) -> Result<(), ProblemDetails> {
        Err(sqlite_err("unused"))
    }
    async fn update_line(&mut self, _id: &DocumentId, _line: &Line) -> Result<(), ProblemDetails> {
        Err(sqlite_err("unused"))
    }
    async fn remove_line(
        &mut self,
        _id: &DocumentId,
        _line: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        Err(sqlite_err("unused"))
    }
    async fn amounts(&mut self, _id: &DocumentId) -> Result<Vec<(i64, i64)>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn finish_patch(
        &mut self,
        _id: &DocumentId,
        _revision: i64,
        _total: Money,
        _tax: Money,
    ) -> Result<(), ProblemDetails> {
        Err(sqlite_err("unused"))
    }
    async fn check_period(&mut self, date: BusinessDate) -> Result<(), ProblemDetails> {
        let period = date.to_string();
        let row: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT lock_status, lock_epoch FROM fin_period_lock
                 WHERE org_id=?1 AND book_code='REGISTER' AND period_id=?2",
                params![self.ctx.org_id.as_str(), &period[..7]],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sqlite_err)?;
        if !row.is_some_and(|(s, e)| s == "OPEN" && e > 0) {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.period_locked",
                "Register period is closed or unconfigured",
            )
            .with_status(409));
        }
        Ok(())
    }
    async fn posting_lines(
        &mut self,
        _id: &DocumentId,
    ) -> Result<Vec<PostingLine>, ProblemDetails> {
        Ok(Vec::new())
    }
    async fn adjust(
        &mut self,
        _key: &Resource,
        _delta: i64,
        _idempotency: &str,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn next_number(
        &mut self,
        doc_type: &str,
        year: i16,
        node: &str,
    ) -> Result<String, ProblemDetails> {
        let series = format!("{doc_type}:{year}:{node}");
        let n: i64 = self
            .conn
            .query_row(
                "INSERT INTO sys_doc_sequence(series_key,last_number) VALUES(?1,1)
                 ON CONFLICT(series_key) DO UPDATE SET last_number=last_number+1
                 RETURNING last_number",
                [&series],
                |r| r.get(0),
            )
            .map_err(sqlite_err)?;
        Ok(format!("{node}-{year}-{n:06}"))
    }
    async fn record(
        &mut self,
        _id: &DocumentId,
        _date: BusinessDate,
        _movement: &Movement,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn seal(
        &mut self,
        id: &DocumentId,
        number: &str,
        revision: i64,
    ) -> Result<(), ProblemDetails> {
        let changed = self
            .conn
            .execute(
                "UPDATE doc_header SET status='POSTED', number=?3, posted_at=?4, posted_by=?5
                 WHERE org_id=?1 AND id=?2 AND status='DRAFT' AND draft_revision=?6",
                params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    number,
                    NOW_MS,
                    self.ctx.actor_id.as_str(),
                    revision
                ],
            )
            .map_err(sqlite_err)?;
        if changed != 1 {
            return Err(revision_conflict());
        }
        Ok(())
    }
    async fn reversal_draft(&mut self, _c: &Correction) -> Result<(), ProblemDetails> {
        Err(sqlite_err("unused"))
    }
    async fn mark_reversed(&mut self, _id: &DocumentId) -> Result<(), ProblemDetails> {
        Err(sqlite_err("unused"))
    }
    async fn post_with_hooks(
        &mut self,
        _doc: &DocumentId,
        _date: BusinessDate,
        _currency: CurrencyCode,
        _base: Option<PostingGroup>,
        _key: &str,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
    async fn commit_journal(
        &mut self,
        _group: PostingGroup,
        _key: &str,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DIR_ID: &str = "dir_00000000000000000000000006";
const NOW_MS: i64 = 1_776_211_200_000;

fn role_ctx(org: &OrgId, tenant: &TenantId, role: &str, actor_kind: ActorKind) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant.clone(),
        org_id: org.clone(),
        actor_id: ActorId::generate(),
        actor_kind,
        correlation_id: CommandReceiptId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn open_db(org: &OrgId, tenant: &TenantId) -> Res<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    apply_data_plane_migrations(&conn)?;
    conn.execute_batch("COMMIT")?;
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'BatchCo','RU','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}')",
        [org.as_str(), tenant.as_str()],
    )?;
    conn.execute_batch(&format!(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_ID}',0,'Main','main',TRUE,'/');
         INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
         VALUES('{org}','REGISTER','2026-12','OPEN',1,'fixture',0);
         CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
         INSERT INTO _aifina_authority_state(id,active_lineage_id) VALUES(1,'NODE_A') ON CONFLICT(id) DO NOTHING;
         CREATE TABLE IF NOT EXISTS sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;"
    ))?;
    Ok(conn)
}

#[tokio::test]
async fn batch_validation_enforces_post_ability_uniqueness_and_digest() -> Res {
    let org = OrgId::from_parts(1, 0, 1);
    let tenant = TenantId::generate();
    let d1 = DocumentId::from_parts(1, 0, 1);
    let d2 = DocumentId::from_parts(1, 0, 2);

    let entries = vec![
        ConfirmedDocEntry {
            doc_id: d1.clone(),
            expected_revision: 1,
            source_key: Some("pay_01J00000000000000000000001".into()),
            attempt_key: "att-1".into(),
        },
        ConfirmedDocEntry {
            doc_id: d2.clone(),
            expected_revision: 2,
            source_key: Some("pay_01J00000000000000000000002".into()),
            attempt_key: "att-2".into(),
        },
    ];
    let digest = compute_batch_digest(org.as_str(), &entries)?;
    let batch = ConfirmedPostingBatch {
        intent_key: "batch-z146".into(),
        expected_digest: digest.clone(),
        entries: entries.clone(),
    };

    // Approver without doc.primary.post, CFO, read-only auditor, and non-human actors are rejected.
    for (role, kind) in [
        ("bank_treasury_operator", ActorKind::Human),
        ("cfo", ActorKind::Human),
        ("external_auditor", ActorKind::Human),
        ("chief_accountant", ActorKind::Ai),
    ] {
        let ctx = role_ctx(&org, &tenant, role, kind);
        let err = batch.validate(&ctx, true).expect_err("must deny");
        assert_eq!(err.status, 403, "expected 403 for {role}/{kind:?}");
        assert_eq!(
            require_document_post_ability(&ctx, true)
                .unwrap_err()
                .status,
            403
        );
    }

    let accountant = role_ctx(&org, &tenant, "chief_accountant", ActorKind::Human);
    batch.validate(&accountant, true)?;

    // Swapping one document key or revision invalidates the canonical JCS digest.
    let mut tampered = batch.clone();
    tampered.entries[1].doc_id = DocumentId::from_parts(1, 0, 99);
    let err = tampered
        .validate(&accountant, true)
        .expect_err("tampered doc");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");

    let mut drifted = batch.clone();
    drifted.entries[0].expected_revision = 9;
    let err = drifted
        .validate(&accountant, true)
        .expect_err("drifted rev");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");

    // Duplicates are rejected even when digest is recomputed over them.
    let mut dup_entries = entries.clone();
    dup_entries[1].doc_id = d1.clone();
    let dup = ConfirmedPostingBatch {
        intent_key: "batch-dup".into(),
        expected_digest: compute_batch_digest(org.as_str(), &dup_entries)?,
        entries: dup_entries,
    };
    let err = dup.validate(&accountant, true).expect_err("dup doc");
    assert_eq!(err.code, "aifina.validation.duplicate_document");

    // Cross-org validation fails because org_id is bound inside the digest.
    let org_b = OrgId::from_parts(1, 0, 2);
    let ctx_b = role_ctx(&org_b, &tenant, "chief_accountant", ActorKind::Human);
    let err = batch.validate(&ctx_b, true).expect_err("cross org digest");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");

    // Period-lock classification handles both domain codes and SQLite trigger errors.
    assert!(is_period_lock_error(&ProblemDetails::from_code(
        "aifina.ledger.period_locked",
        "closed"
    )));
    assert!(is_period_lock_error(&ProblemDetails::from_code(
        "aifina.ledger.period_closed",
        "closed"
    )));
    assert!(is_period_lock_error(&ProblemDetails::from_code(
        "aifina.infra.sqlite_write_failed",
        "ERR_PERIOD_CLOSED"
    )));
    assert!(!is_period_lock_error(&ProblemDetails::from_code(
        "aifina.validation.invalid_payload",
        "other"
    )));
    Ok(())
}

#[tokio::test]
async fn post_requiring_sealed_group_refuses_zero_and_rolls_back_atomically() -> Res {
    let org = OrgId::from_parts(1, 0, 1);
    let tenant = TenantId::generate();
    let conn = open_db(&org, &tenant)?;
    let ctx = role_ctx(&org, &tenant, "chief_accountant", ActorKind::Human);
    let doc_id = DocumentId::from_parts(1, 0, 10);
    let date = BusinessDate::parse("2026-12-21")?;
    let draft = Draft {
        doc_id: doc_id.clone(),
        doc_type: "PRIMARY_DOCUMENT".into(),
        economic_date: date,
        currency: CurrencyCode::RUB,
        direction_id: PrefixedUlid::parse(DIR_ID)?,
    };

    // Create draft in its own transaction.
    conn.execute_batch("BEGIN IMMEDIATE")?;
    {
        let mut repo = SqliteDocRepo {
            conn: &conn,
            ctx: &ctx,
        };
        repo.create(&draft).await?;
    }
    conn.execute_batch("COMMIT")?;

    // Mandatory-book refusal when sealed_entry_count == 0 leaves doc_header DRAFT and 0 numbers.
    assert_eq!(
        require_sealed_group(0).expect_err("zero refused").code,
        "aifina.ledger.missing_posting_group"
    );
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let err = {
        let mut repo = SqliteDocRepo {
            conn: &conn,
            ctx: &ctx,
        };
        post_requiring_sealed_group(
            &mut repo,
            SealedPostTarget {
                doc_id: &doc_id,
                expected_draft_revision: 0,
                date,
                node: "NODE_A",
                key: "att-zero",
            },
            Vec::<Movement>::new(),
            0,
        )
        .await
        .expect_err("must refuse without sealed journal group")
    };
    conn.execute_batch("ROLLBACK")?;
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.ledger.missing_posting_group");

    let (status, number): (String, Option<String>) = conn.query_row(
        "SELECT status, number FROM doc_header WHERE org_id=?1 AND id=?2",
        [org.as_str(), doc_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(status, "DRAFT");
    assert_eq!(number, None);
    let seq_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM sys_doc_sequence", [], |r| r.get(0))?;
    assert_eq!(seq_count, 0);

    // Retry with a verified sealed group count (>= 1) seals cleanly once.
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let assigned = {
        let mut repo = SqliteDocRepo {
            conn: &conn,
            ctx: &ctx,
        };
        post_requiring_sealed_group(
            &mut repo,
            SealedPostTarget {
                doc_id: &doc_id,
                expected_draft_revision: 0,
                date,
                node: "NODE_A",
                key: "att-ok",
            },
            Vec::<Movement>::new(),
            2,
        )
        .await?
    };
    conn.execute_batch("COMMIT")?;
    assert!(!assigned.is_empty());

    let (status, number): (String, Option<String>) = conn.query_row(
        "SELECT status, number FROM doc_header WHERE org_id=?1 AND id=?2",
        [org.as_str(), doc_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(status, "POSTED");
    assert_eq!(number.as_deref(), Some(assigned.as_str()));

    // Repeating with stale revision fails closed without consuming a second number.
    let before_seq: i64 = conn.query_row(
        "SELECT last_number FROM sys_doc_sequence LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let dup_err = {
        let mut repo = SqliteDocRepo {
            conn: &conn,
            ctx: &ctx,
        };
        post_requiring_sealed_group(
            &mut repo,
            SealedPostTarget {
                doc_id: &doc_id,
                expected_draft_revision: 0,
                date,
                node: "NODE_A",
                key: "att-ok",
            },
            Vec::<Movement>::new(),
            2,
        )
        .await
        .expect_err("stale revision must fail")
    };
    conn.execute_batch("ROLLBACK")?;
    assert_eq!(dup_err.code, "aifina.ledger.draft_revision_conflict");
    let after_seq: i64 = conn.query_row(
        "SELECT last_number FROM sys_doc_sequence LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(before_seq, after_seq);

    // Silence unused imports when Resource/Money types are exercised in future extensions.
    let _ = (
        Money::zero(CurrencyCode::RUB),
        std::marker::PhantomData::<Resource>,
    );
    Ok(())
}
