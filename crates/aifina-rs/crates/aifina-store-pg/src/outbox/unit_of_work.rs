use super::{
    Arc, BoxFuture, Mutex, OutboxEvent, OutboxPort, PgConnection, PgPool, PgStoreError,
    PoolConnection, Postgres, ProblemDetails, TenantCtx, TenantPrologueCtx,
    capture_post_commit_wal_lsn_on_conn_impl, complete_cmd_receipt_cas_pg19,
    enqueue_outbox_event_on_conn,
};

/// Active single-connection PG unit of work coordinating business effects, [`OutboxPort`],
/// and `cmd_receipt` TX2 CAS completion in one atomic PostgreSQL transaction.
pub struct PgCommandUnitOfWork {
    conn: Arc<Mutex<Option<PoolConnection<Postgres>>>>,
    org_id: String,
    committed: bool,
}

impl PgCommandUnitOfWork {
    /// Opens a write transaction on one pooled connection with 8-GUC prologue,
    /// `pg_advisory_xact_lock_shared`, and `axioma.assert_write_admission`.
    pub async fn begin_write(
        pool: &PgPool,
        prologue: &TenantPrologueCtx,
    ) -> Result<Self, PgStoreError> {
        prologue.validate()?;
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        sqlx::query("BEGIN")
            .execute(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        let init_res: Result<(), PgStoreError> = async {
            sqlx::query("SET LOCAL statement_timeout = '15000ms'")
                .execute(&mut *conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            let read_sens = if prologue.read_sensitive {
                "true"
            } else {
                "false"
            };
            let sandbox = if prologue.sandbox { "true" } else { "false" };
            let epoch_s = prologue.placement_epoch.to_string();

            sqlx::query(
                "SELECT
                    set_config('axioma.tenant_id',             $1, true),
                    set_config('axioma.org_id',                $2, true),
                    set_config('axioma.actor_id',              $3, true),
                    set_config('axioma.active_persona',        $4, true),
                    set_config('axioma.visible_direction_ids', $5, true),
                    set_config('axioma.read_sensitive',        $6, true),
                    set_config('axioma.sandbox',               $7, true),
                    set_config('axioma.placement_epoch',       $8, true)",
            )
            .bind(&prologue.tenant_id)
            .bind(&prologue.org_id)
            .bind(&prologue.actor_id)
            .bind(&prologue.active_persona)
            .bind(&prologue.visible_direction_ids)
            .bind(read_sens)
            .bind(sandbox)
            .bind(epoch_s)
            .execute(&mut *conn)
            .await
            .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &prologue.org_id))?;

            sqlx::query("SELECT axioma.assert_write_admission($1)")
                .bind(&prologue.org_id)
                .execute(&mut *conn)
                .await
                .map_err(|e| crate::tenant_tx::map_sqlx_error(e, &prologue.org_id))?;

            Ok(())
        }
        .await;

        if let Err(err) = init_res {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            return Err(err);
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(Some(conn))),
            org_id: prologue.org_id.clone(),
            committed: false,
        })
    }

    /// Returns an [`OutboxPort`] handle bound directly to this unit-of-work transaction connection.
    #[must_use]
    pub fn bound_outbox(&self) -> PgBoundOutbox {
        PgBoundOutbox {
            conn: Arc::clone(&self.conn),
        }
    }

    /// Runs arbitrary SQL mutations on the unit-of-work transaction connection.
    pub async fn execute_on_tx<F, T>(&self, op: F) -> Result<T, PgStoreError>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> BoxFuture<'c, Result<T, PgStoreError>>,
    {
        let mut guard = self.conn.lock().await;
        let Some(conn) = guard.as_mut() else {
            return Err(PgStoreError::Backend(
                "unit-of-work transaction already closed".to_owned(),
            ));
        };
        op(&mut *conn).await
    }

    /// Verifies `lease_token` ownership, completes `cmd_receipt`, commits the single PG
    /// transaction (business effects + outbox + receipt), and captures the post-commit WAL LSN.
    pub async fn commit_with_receipt_cas(
        mut self,
        idempotency_key: &str,
        expected_lease_token: &str,
        status_code: i32,
        result_jcs: &str,
    ) -> Result<(String, String), PgStoreError> {
        let mut guard = self.conn.lock().await;
        let Some(mut conn) = guard.take() else {
            return Err(PgStoreError::Backend(
                "unit-of-work transaction already closed".to_owned(),
            ));
        };

        let receipt_res = complete_cmd_receipt_cas_pg19(
            &mut conn,
            &self.org_id,
            idempotency_key,
            expected_lease_token,
            status_code,
            result_jcs,
        )
        .await;

        let receipt_id = match receipt_res {
            Ok(id) => id,
            Err(err) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                return Err(err);
            }
        };

        if let Err(err) = sqlx::query("COMMIT").execute(&mut *conn).await {
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
            return Err(crate::tenant_tx::map_sqlx_error(err, &self.org_id));
        }

        self.committed = true;
        let post_commit_lsn = capture_post_commit_wal_lsn_on_conn_impl(&mut conn).await?;
        Ok((receipt_id, post_commit_lsn))
    }

    /// Explicitly rolls back the unit of work (business writes + outbox + receipt update).
    pub async fn rollback(mut self) -> Result<(), PgStoreError> {
        let mut guard = self.conn.lock().await;
        self.committed = true;
        if let Some(mut conn) = guard.take() {
            sqlx::query("ROLLBACK")
                .execute(&mut *conn)
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        }
        Ok(())
    }
}

impl Drop for PgCommandUnitOfWork {
    fn drop(&mut self) {
        if !self.committed
            && let Ok(mut guard) = self.conn.try_lock()
            && let Some(conn) = guard.take()
        {
            // Dropping an uncommitted PoolConnection whose transaction was open:
            // close() terminates the backend cleanly instead of returning a dirty connection.
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                drop(handle.spawn(async move {
                    let _ = conn.close().await;
                }));
            }
        }
    }
}

/// [`OutboxPort`] implementation bound to a [`PgCommandUnitOfWork`] connection.
///
/// Guarantees that `OutboxPort::enqueue_event(&ctx, event)` writes into `public.sys_outbox`
/// inside the exact same PostgreSQL transaction as business effects and `cmd_receipt` completion.
#[derive(Clone)]
pub struct PgBoundOutbox {
    conn: Arc<Mutex<Option<PoolConnection<Postgres>>>>,
}

impl OutboxPort for PgBoundOutbox {
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if event.org_id != ctx.org_id {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.boundary_arg_forbidden",
                    "outbox event org_id does not match TenantCtx.org_id",
                ));
            }
            let mut guard = self.conn.lock().await;
            let Some(conn) = guard.as_mut() else {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "outbox transaction already closed",
                ));
            };
            enqueue_outbox_event_on_conn(&mut *conn, &event)
                .await
                .map_err(|e| e.to_problem_details())
        })
    }
}

/// Standalone [`OutboxPort`] adapter opening an isolated 8-GUC transaction on `pool`
/// when invoked outside an explicit [`PgCommandUnitOfWork`].
#[derive(Clone)]
pub struct PgOutboxStore {
    pool: PgPool,
}

impl PgOutboxStore {
    /// Creates a new [`PgOutboxStore`].
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl OutboxPort for PgOutboxStore {
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            if event.org_id != ctx.org_id {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.boundary_arg_forbidden",
                    "outbox event org_id does not match TenantCtx.org_id",
                ));
            }
            let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)
                .map_err(|e| e.to_problem_details())?;
            let uow = PgCommandUnitOfWork::begin_write(&self.pool, &prologue)
                .await
                .map_err(|e| e.to_problem_details())?;
            uow.bound_outbox().enqueue_event(ctx, event).await?;
            let mut mut_uow = uow;
            mut_uow.committed = true;
            let mut guard = mut_uow.conn.lock().await;
            if let Some(mut conn) = guard.take() {
                sqlx::query("COMMIT")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()).to_problem_details())?;
            }
            Ok(())
        })
    }
}
