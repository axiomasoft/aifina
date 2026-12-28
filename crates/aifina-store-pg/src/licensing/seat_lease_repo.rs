//! Per-instance seat allocation and fencing on the caller's PostgreSQL transaction.
use super::PgEntitlementStore;
use crate::{PgStoreError, TenantTx};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_licensing::PRODUCT_CODE;
use aifina_ports::licensing::seat_lease::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use sqlx::Row;

mod admission;
pub use admission::{
    PRIORITY_THRESHOLD, RDSH_IDLE_EVICT_SEC, can_admit_seat, evict_seat_in_tx, is_borrow_active,
    is_fencing_current, is_lru_evict_eligible, is_priority_eligible, with_seat_grant,
};
pub(crate) use admission::{dispatch, list, verify_seat_grant_on_conn, verify_write_admission};

struct Seats<'a, 'b> {
    tx: &'a mut TenantTx<'b>,
    ctx: &'a TenantCtx,
    license: Option<&'a PgEntitlementStore>,
}

pub(super) struct EvictOutcome {
    pub(super) status: &'static str,
    pub(super) client_grace_window: i64,
    pub(super) fencing_seq: i64,
    pub(super) released: bool,
}

fn invalid() -> ProblemDetails {
    ProblemDetails::from_code("SEAT_LEASE_INVALID", "Current seat grant required").with_status(403)
}

fn fencing_mismatch() -> ProblemDetails {
    ProblemDetails::from_code("SEAT_FENCING_MISMATCH", "Seat lease generation mismatch")
        .with_status(409)
}

fn backend(e: sqlx::Error) -> ProblemDetails {
    crate::tenant_tx::map_sqlx_error(e, "lic_seat_leases").to_problem_details()
}

fn random() -> Result<[u8; 32], ProblemDetails> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "Seat entropy unavailable",
        )
        .with_status(503)
    })?;
    Ok(bytes)
}

fn id(prefix: &str) -> Result<PrefixedUlid, ProblemDetails> {
    PrefixedUlid::generate(prefix).map_err(|_| invalid())
}

impl Seats<'_, '_> {
    async fn audit(&mut self, lease: &PrefixedUlid, event: &str) -> Result<(), ProblemDetails> {
        sqlx::query("INSERT INTO lic_seat_audit_log(audit_id,tenant_id,instance_id,product_code,event_type,
            lease_id,principal_id,slot_key,active_seats_after,max_seats_snapshot,actor_principal_id)
            SELECT $1,l.tenant_id,l.instance_id,l.product_code,$2,l.lease_id,l.principal_id,l.slot_key,
            (SELECT count(*) FROM lic_seat_leases a WHERE (a.tenant_id,a.instance_id,a.product_code)=
            (l.tenant_id,l.instance_id,l.product_code) AND a.status IN ('active','soft_evict_pending') AND a.expires_at>now()),
            p.max_concurrent_seats,$3 FROM lic_seat_leases l JOIN lic_seat_pools p USING(tenant_id,instance_id,product_code)
            WHERE l.lease_id=$4")
            .bind(id("sau")?.as_str()).bind(event).bind(self.ctx.actor_id.as_str()).bind(lease.as_str())
            .execute(self.tx.conn()).await.map_err(backend)?;
        Ok(())
    }

    async fn acquire(&mut self, req: AcquireSeatRequest) -> Result<SeatLeaseGrant, ProblemDetails> {
        if req.product_code != PRODUCT_CODE
            || req.execution_context_id.trim().is_empty()
            || req.execution_context_id.len() > 256
        {
            return Err(invalid());
        }
        let tenant = self.ctx.tenant_id.as_str();
        let actor = self.ctx.actor_id.as_str();
        let now: i64 = sqlx::query_scalar("SELECT floor(extract(epoch from now()))::bigint")
            .fetch_one(self.tx.conn())
            .await
            .map_err(backend)?;
        let (diag, _, _) = self
            .license
            .ok_or_else(invalid)?
            .evaluate_org_in_tx(self.tx, self.ctx.org_id.as_str(), now)
            .await?;
        if diag.account_id.as_deref() != Some(tenant)
            || diag.max_concurrent_seats == 0
            || !matches!(
                diag.mode,
                aifina_ports::EntitlementMode::Active | aifina_ports::EntitlementMode::GraceFull
            )
        {
            return Err(invalid());
        }
        let instance = diag
            .verified_payload
            .as_ref()
            .and_then(|p| p.plane_a_instance.instance_id.as_deref())
            .unwrap_or("cloud-global");
        let cap = i64::from(diag.max_concurrent_seats);
        let db = self.tx.conn();
        sqlx::query("INSERT INTO lic_seat_pools(tenant_id,instance_id,product_code,max_concurrent_seats,envelope_seq,slot_salt)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
            .bind(tenant).bind(instance).bind(PRODUCT_CODE).bind(cap).bind(diag.envelope_seq).bind(random()?.to_vec())
            .execute(&mut *db).await.map_err(backend)?;
        let (salt,seq,mut pool_epoch,placement_epoch,old_cap):(Vec<u8>,i64,i64,i64,i64)=sqlx::query_as(
            "SELECT slot_salt,envelope_seq,pool_epoch,current_setting('axioma.placement_epoch')::bigint,max_concurrent_seats
             FROM lic_seat_pools WHERE tenant_id=$1 AND instance_id=$2 AND product_code=$3 FOR UPDATE")
            .bind(tenant).bind(instance).bind(PRODUCT_CODE).fetch_one(&mut *db).await.map_err(backend)?;
        if seq > diag.envelope_seq {
            return Err(invalid());
        }
        if seq < diag.envelope_seq {
            pool_epoch=sqlx::query_scalar("UPDATE lic_seat_pools SET pool_epoch=pool_epoch+CASE WHEN max_concurrent_seats>$5 THEN 1 ELSE 0 END,envelope_seq=$4,
                max_concurrent_seats=$5,updated_at=now() WHERE tenant_id=$1 AND instance_id=$2 AND product_code=$3 RETURNING pool_epoch")
                .bind(tenant).bind(instance).bind(PRODUCT_CODE).bind(diag.envelope_seq).bind(cap)
                .fetch_one(&mut *db).await.map_err(backend)?;
        }
        sqlx::query("UPDATE lic_seat_leases SET status=CASE WHEN expires_at<=now() THEN 'expired' ELSE 'soft_evict_pending' END
            WHERE tenant_id=$1 AND instance_id=$2 AND product_code=$3 AND status='active' AND (expires_at<=now() OR $4)")
            .bind(tenant).bind(instance).bind(PRODUCT_CODE).bind(seq<diag.envelope_seq && cap<old_cap).execute(&mut *db).await.map_err(backend)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&salt).map_err(|_| invalid())?;
        mac.update(format!("{tenant}:{actor}:{}", req.execution_context_id).as_bytes());
        let slot = hex::encode(mac.finalize().into_bytes());
        let prior:Option<(String,bool)>=sqlx::query_as("SELECT lease_id,status='active' FROM lic_seat_leases
            WHERE tenant_id=$1 AND instance_id=$2 AND product_code=$3 AND slot_key=$4 AND status IN ('active','soft_evict_pending') FOR UPDATE")
            .bind(tenant).bind(instance).bind(PRODUCT_CODE).bind(&slot).fetch_optional(&mut *db).await.map_err(backend)?;
        let takeover = prior.as_ref().is_some_and(|(_, active)| *active);
        if takeover {
            let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM lic_seat_audit_log WHERE tenant_id=$1 AND instance_id=$2
                AND product_code=$3 AND slot_key=$4 AND event_type='takeover' AND created_at>now()-interval '60 seconds'")
                .bind(tenant).bind(instance).bind(PRODUCT_CODE).bind(&slot).fetch_one(&mut *db).await.map_err(backend)?;
            if attempts >= 3 {
                return Err(
                    ProblemDetails::from_code("SLOT_CONTESTED", "Too many takeovers")
                        .with_status(409),
                );
            }
        } else if active_count(db, tenant, instance).await? >= cap {
            return Err(ProblemDetails::from_code(
                "SEAT_POOL_EXHAUSTED",
                "All seats occupied. Archive reads remain available.",
            )
            .with_status(429));
        }
        let lease_id = match prior {
            Some((lease, _)) => {
                PrefixedUlid::parse_with_prefix("lse", &lease).map_err(|_| invalid())?
            }
            None => id("lse")?,
        };
        let token = random()?;
        let lease_token = hex::encode(token);
        let kind = serde_json::to_value(req.client_kind).map_err(|_| invalid())?;
        let (fencing_seq,expires_at_secs)=sqlx::query_as("INSERT INTO lic_seat_leases
            (lease_id,tenant_id,instance_id,product_code,principal_id,slot_key,execution_context_id,client_kind,status,lease_token_hash,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,'active',$9,now()+interval '150 seconds')
            ON CONFLICT(lease_id) DO UPDATE SET fencing_seq=lic_seat_leases.fencing_seq+1,
            status='active',last_heartbeat_at=now(),client_kind=excluded.client_kind,expires_at=excluded.expires_at,
            lease_token_hash=excluded.lease_token_hash RETURNING fencing_seq,floor(extract(epoch from expires_at))::bigint")
            .bind(lease_id.as_str()).bind(tenant).bind(instance).bind(PRODUCT_CODE).bind(actor).bind(slot)
            .bind(req.execution_context_id).bind(kind.as_str()).bind(Sha256::digest(lease_token.as_bytes()).to_vec())
            .fetch_one(&mut *db).await.map_err(backend)?;
        self.audit(&lease_id, if takeover { "takeover" } else { "acquire" })
            .await?;
        Ok(SeatLeaseGrant {
            lease_id,
            lease_token,
            fencing_seq,
            pool_epoch,
            placement_epoch,
            heartbeat_after_sec: 30 + token[0] % 11,
            expires_at_secs,
        })
    }

    async fn lock_holder(
        &mut self,
        g: &SeatLeaseGrant,
        heartbeat: bool,
    ) -> Result<(), ProblemDetails> {
        lock_holder_on_conn(self.tx.conn(), self.ctx, g, heartbeat).await
    }

    fn ensure_evict_authority(&self) -> Result<(), ProblemDetails> {
        if !matches!(
            self.ctx.active_role_id.as_str(),
            "instance_admin" | "builtin.instance_admin"
        ) || self.ctx.actor_kind != aifina_core::ActorKind::Human
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// Initiate (`confirm = false`) or confirm (`confirm = true`) seat eviction in one transaction.
    /// `soft_evict_pending` blocks new writes immediately but keeps the slot occupied until
    /// confirmed (`status = 'evicted'`, `fencing_seq = fencing_seq + 1`).
    pub(super) async fn evict_seat(
        &mut self,
        lease: &PrefixedUlid,
        expected_fencing_seq: Option<i64>,
        confirm: bool,
    ) -> Result<EvictOutcome, ProblemDetails> {
        self.ensure_evict_authority()?;
        let row: Option<(String, i64, bool)> = sqlx::query_as(
            "SELECT l.status, l.fencing_seq, (l.expires_at > now())
             FROM lic_seat_leases l
             JOIN lic_seat_pools p USING (tenant_id, instance_id, product_code)
             JOIN lic_scope_state s
               ON s.account_id = p.tenant_id
              AND coalesce(s.instance_id, 'cloud-global') = p.instance_id
             JOIN lic_org_scope_binding b
               ON b.scope_key = s.scope_key
              AND b.org_id = $4
              AND b.account_id = p.tenant_id
             WHERE l.lease_id = $1
               AND p.product_code = $2
               AND p.tenant_id = $3
             FOR UPDATE OF p, l",
        )
        .bind(lease.as_str())
        .bind(PRODUCT_CODE)
        .bind(self.ctx.tenant_id.as_str())
        .bind(self.ctx.org_id.as_str())
        .fetch_optional(self.tx.conn())
        .await
        .map_err(backend)?;
        let (status, current_seq, unexpired) = row.ok_or_else(invalid)?;
        let eligible = unexpired
            && if confirm {
                matches!(status.as_str(), "active" | "soft_evict_pending")
            } else {
                status == "active"
            };
        if !eligible {
            return Err(invalid());
        }
        if let Some(expected) = expected_fencing_seq
            && expected != current_seq
        {
            return Err(fencing_mismatch());
        }
        if confirm {
            let new_seq: i64 = sqlx::query_scalar(
                "UPDATE lic_seat_leases
                 SET status = 'evicted',
                     fencing_seq = fencing_seq + 1,
                     released_at = now(),
                     eviction_reason = COALESCE(eviction_reason, 'admin_evict_confirmed')
                 WHERE lease_id = $1
                   AND tenant_id = $2
                   AND product_code = $3
                   AND status IN ('active', 'soft_evict_pending')
                   AND expires_at > now()
                   AND fencing_seq = $4
                 RETURNING fencing_seq",
            )
            .bind(lease.as_str())
            .bind(self.ctx.tenant_id.as_str())
            .bind(PRODUCT_CODE)
            .bind(current_seq)
            .fetch_optional(self.tx.conn())
            .await
            .map_err(backend)?
            .ok_or_else(invalid)?;
            self.audit(lease, "evicted").await?;
            Ok(EvictOutcome {
                status: "evicted",
                client_grace_window: 0,
                fencing_seq: new_seq,
                released: true,
            })
        } else {
            let kept_seq: i64 = sqlx::query_scalar(
                "UPDATE lic_seat_leases
                 SET status = 'soft_evict_pending',
                     eviction_reason = COALESCE(eviction_reason, 'admin_soft_evict')
                 WHERE lease_id = $1
                   AND tenant_id = $2
                   AND product_code = $3
                   AND status = 'active'
                   AND expires_at > now()
                   AND fencing_seq = $4
                 RETURNING fencing_seq",
            )
            .bind(lease.as_str())
            .bind(self.ctx.tenant_id.as_str())
            .bind(PRODUCT_CODE)
            .bind(current_seq)
            .fetch_optional(self.tx.conn())
            .await
            .map_err(backend)?
            .ok_or_else(invalid)?;
            self.audit(lease, "soft_evict_pending").await?;
            Ok(EvictOutcome {
                status: "soft_evict_pending",
                client_grace_window: 900,
                fencing_seq: kept_seq,
                released: false,
            })
        }
    }

    async fn remove(
        &mut self,
        lease: &PrefixedUlid,
        status: &str,
        grant: Option<&SeatLeaseGrant>,
    ) -> Result<(), ProblemDetails> {
        sqlx::query("SELECT 1 FROM lic_seat_pools p JOIN lic_seat_leases l USING(tenant_id,instance_id,product_code)
            WHERE lease_id=$1 AND p.product_code=$2 AND p.tenant_id=$3 FOR UPDATE OF p")
            .bind(lease.as_str()).bind(PRODUCT_CODE).bind(self.ctx.tenant_id.as_str()).fetch_optional(self.tx.conn()).await.map_err(backend)?.ok_or_else(invalid)?;
        if let Some(g) = grant {
            self.lock_holder(g, false).await?;
        }
        sqlx::query("UPDATE lic_seat_leases SET status=$2,released_at=now() WHERE lease_id=$1 AND status='active'
            AND expires_at>now() RETURNING lease_id")
            .bind(lease.as_str()).bind(status).fetch_optional(self.tx.conn()).await.map_err(backend)?.ok_or_else(invalid)?;
        self.audit(lease, status).await
    }
}

pub(super) async fn lock_holder_on_conn(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    g: &SeatLeaseGrant,
    heartbeat: bool,
) -> Result<(), ProblemDetails> {
    let lock = if heartbeat {
        " FOR UPDATE OF l"
    } else {
        " FOR SHARE OF p,l"
    };
    let sql = format!(
        "SELECT 1 FROM lic_seat_leases l JOIN lic_seat_pools p USING(tenant_id,instance_id,product_code)
          JOIN lic_scope_state s ON s.account_id=p.tenant_id AND coalesce(s.instance_id,'cloud-global')=p.instance_id
          JOIN lic_org_scope_binding b ON b.scope_key=s.scope_key AND b.org_id=$1 AND b.account_id=p.tenant_id
          WHERE l.lease_id=$2 AND l.principal_id=$3 AND l.tenant_id=$4 AND l.product_code=$5
          AND l.fencing_seq=$6 AND p.pool_epoch=$7 AND current_setting('axioma.placement_epoch')::bigint=$8
          AND l.lease_token_hash=$9 AND p.envelope_seq=s.last_accepted_envelope_seq
          AND l.status='active' AND l.expires_at>now(){lock}"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ctx.org_id.as_str())
        .bind(g.lease_id.as_str())
        .bind(ctx.actor_id.as_str())
        .bind(ctx.tenant_id.as_str())
        .bind(PRODUCT_CODE)
        .bind(g.fencing_seq)
        .bind(g.pool_epoch)
        .bind(g.placement_epoch)
        .bind(Sha256::digest(g.lease_token.as_bytes()).to_vec())
        .fetch_optional(&mut *conn)
        .await
        .map_err(backend)?
        .ok_or_else(invalid)?;
    Ok(())
}

pub(super) async fn active_count(
    db: &mut sqlx::PgConnection,
    tenant: &str,
    instance: &str,
) -> Result<i64, ProblemDetails> {
    sqlx::query_scalar("SELECT count(*) FROM lic_seat_leases WHERE tenant_id=$1 AND instance_id=$2 AND product_code=$3 AND status IN ('active','soft_evict_pending') AND expires_at>now()")
        .bind(tenant).bind(instance).bind(PRODUCT_CODE).fetch_one(db).await.map_err(backend)
}

impl SeatLeasePort for Seats<'_, '_> {
    fn acquire_seat(&mut self, req: AcquireSeatRequest) -> SeatResult<'_, SeatLeaseGrant> {
        Box::pin(self.acquire(req))
    }
    fn heartbeat_seat(&mut self, mut grant: SeatLeaseGrant) -> SeatResult<'_, SeatLeaseGrant> {
        Box::pin(async move {
            self.lock_holder(&grant, true).await?;
            grant.expires_at_secs=sqlx::query_scalar("UPDATE lic_seat_leases SET last_heartbeat_at=now(),
                expires_at=now()+interval '150 seconds' WHERE lease_id=$1 RETURNING floor(extract(epoch from expires_at))::bigint")
                .bind(grant.lease_id.as_str()).fetch_one(self.tx.conn()).await.map_err(backend)?;
            grant.heartbeat_after_sec = 30 + random()?[0] % 11;
            Ok(grant)
        })
    }
    fn release_seat(&mut self, grant: SeatLeaseGrant) -> SeatResult<'_, ()> {
        Box::pin(async move { self.remove(&grant.lease_id, "released", Some(&grant)).await })
    }
    fn force_evict_seat(&mut self, lease: PrefixedUlid) -> SeatResult<'_, ()> {
        Box::pin(async move {
            self.evict_seat(&lease, None, false).await?;
            Ok(())
        })
    }
    fn verify_write_admission<'a>(&'a mut self, g: &'a SeatLeaseGrant) -> SeatResult<'a, ()> {
        Box::pin(self.lock_holder(g, false))
    }
    fn list_active_seats(&mut self) -> SeatResult<'_, Vec<SeatSummary>> {
        Box::pin(async move {
            let rows=sqlx::query("SELECT l.lease_id,l.client_kind,floor(extract(epoch from l.expires_at))::bigint AS expiry
                FROM lic_seat_leases l JOIN lic_scope_state s ON s.account_id=l.tenant_id AND coalesce(s.instance_id,'cloud-global')=l.instance_id
                JOIN lic_org_scope_binding b ON b.scope_key=s.scope_key WHERE b.org_id=$1 AND l.tenant_id=$2 AND l.product_code=$3
                AND l.status IN ('active','soft_evict_pending') AND l.expires_at>now() ORDER BY lease_id")
                .bind(self.ctx.org_id.as_str()).bind(self.ctx.tenant_id.as_str()).bind(PRODUCT_CODE)
                .fetch_all(self.tx.conn()).await.map_err(backend)?;
            Ok(rows
                .into_iter()
                .map(|r| SeatSummary {
                    lease_id: r.get("lease_id"),
                    client_kind: r.get("client_kind"),
                    expires_at_secs: r.get("expiry"),
                })
                .collect())
        })
    }
}
