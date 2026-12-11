use super::{PgStoreError, PrefixedUlid, TenantCtx};

/// Non-overridable OLTP transaction `statement_timeout` ceiling (`15_000 ms`, `P2.2 §3.3`).
pub const MAX_OLTP_STATEMENT_TIMEOUT_MS: u32 = 15_000;

/// Minimum allowed OLTP transaction `statement_timeout` (`100 ms`).
pub const MIN_OLTP_STATEMENT_TIMEOUT_MS: u32 = 100;

/// Validated 8-GUC context applied transaction-locally (`is_local = true`) in [`TenantTx`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantPrologueCtx {
    /// `$1` — `axioma.tenant_id` (`ten_...`).
    pub tenant_id: String,
    /// `$2` — `axioma.org_id` (`org_...`).
    pub org_id: String,
    /// `$3` — `axioma.actor_id` (`usr_...` or `sys:<worker>`).
    pub actor_id: String,
    /// `$4` — `axioma.active_persona` (`|active_persona| == 1`).
    pub active_persona: String,
    /// `$5` — `axioma.visible_direction_ids` (`""`, `"*"`, or CSV of `dir_...`).
    pub visible_direction_ids: String,
    /// `$6` — `axioma.read_sensitive`.
    pub read_sensitive: bool,
    /// `$7` — `axioma.sandbox`.
    pub sandbox: bool,
    /// `$8` — `axioma.placement_epoch` (`>= 1`).
    pub placement_epoch: i64,
}

/// Full [`TenantTx::begin`] descriptor binding the 8 `axioma.*` GUCs, the write-lock flag (`$9`),
/// and the OLTP `statement_timeout` ceiling (`$10`, clamped to `<= 15_000 ms`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantTxPrologue {
    /// Validated 8-GUC context (`$1..$8`).
    pub ctx: TenantPrologueCtx,
    /// `$9` — when `true`, acquires `pg_advisory_xact_lock_shared('org:' || org_id)` in Stmt 1
    /// and opens `BEGIN ISOLATION LEVEL READ COMMITTED`; when `false`, opens
    /// `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY`.
    pub is_write: bool,
    /// `$10` — local OLTP `statement_timeout` in milliseconds (clamped to `100..=15_000`).
    pub statement_timeout_ms: u32,
}

impl TenantTxPrologue {
    /// Creates a write prologue with default `15_000 ms` OLTP timeout cap.
    #[must_use]
    pub fn write(ctx: TenantPrologueCtx) -> Self {
        Self {
            ctx,
            is_write: true,
            statement_timeout_ms: MAX_OLTP_STATEMENT_TIMEOUT_MS,
        }
    }

    /// Creates a read-only prologue with default `15_000 ms` OLTP timeout cap.
    #[must_use]
    pub fn read(ctx: TenantPrologueCtx) -> Self {
        Self {
            ctx,
            is_write: false,
            statement_timeout_ms: MAX_OLTP_STATEMENT_TIMEOUT_MS,
        }
    }

    /// Sets an explicit OLTP `statement_timeout_ms` (clamped to `100..=15_000 ms` on begin).
    #[must_use]
    pub const fn with_statement_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.statement_timeout_ms = timeout_ms;
        self
    }

    /// Returns the effective clamped OLTP `statement_timeout` in milliseconds (`<= 15_000 ms`).
    #[must_use]
    pub const fn effective_statement_timeout_ms(&self) -> u32 {
        if self.statement_timeout_ms < MIN_OLTP_STATEMENT_TIMEOUT_MS {
            MIN_OLTP_STATEMENT_TIMEOUT_MS
        } else if self.statement_timeout_ms > MAX_OLTP_STATEMENT_TIMEOUT_MS {
            MAX_OLTP_STATEMENT_TIMEOUT_MS
        } else {
            self.statement_timeout_ms
        }
    }

    /// Validates all 8 GUC context fields before pool checkout.
    pub fn validate(&self) -> Result<(), PgStoreError> {
        self.ctx.validate()
    }
}

fn is_valid_actor_id(actor_id: &str) -> bool {
    if PrefixedUlid::parse_with_prefix("usr", actor_id).is_ok() {
        return true;
    }
    if let Some(worker) = actor_id.strip_prefix("sys:") {
        return !worker.is_empty()
            && worker.len() <= 64
            && worker
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.');
    }
    false
}

/// Canonicalizes an authenticated role/persona token into the canonical `axioma.active_persona`
/// value enforced by PostgreSQL 19 RLS (`builtin.auditor` -> `external_auditor`, etc.).
#[must_use]
pub fn canonicalize_active_persona(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed {
        "builtin.owner" | "owner" => "owner".to_owned(),
        "builtin.cfo" | "cfo" => "cfo".to_owned(),
        "builtin.chief_accountant" | "chief_accountant" => "chief_accountant".to_owned(),
        "builtin.accountant" | "primary_accountant" => "primary_accountant".to_owned(),
        "builtin.treasury_operator" | "bank_treasury_operator" => {
            "bank_treasury_operator".to_owned()
        }
        "builtin.payroll_specialist" | "hr_payroll" => "hr_payroll".to_owned(),
        "builtin.warehouse_manager" | "warehouse_marketplace" => "warehouse_marketplace".to_owned(),
        "builtin.auditor" | "external_auditor" => "external_auditor".to_owned(),
        "builtin.org_admin" | "org_admin" => "org_admin".to_owned(),
        "builtin.instance_admin" | "instance_admin" => "instance_admin".to_owned(),
        other => other.to_owned(),
    }
}

fn is_valid_persona(persona: &str) -> bool {
    !persona.is_empty()
        && persona.len() <= 96
        && persona
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' || b == b':')
}

impl TenantPrologueCtx {
    /// Builds a validated [`TenantPrologueCtx`] from a server-verified [`TenantCtx`],
    /// propagating the verified `visible_direction_ids` and `read_sensitive` permissions
    /// without escalation (empty direction scope never expands to `*`).
    pub fn from_verified_tenant_ctx(
        ctx: &TenantCtx,
        placement_epoch: i64,
        sandbox: bool,
    ) -> Result<Self, PgStoreError> {
        Self::from_tenant_ctx(
            ctx,
            placement_epoch,
            ctx.visible_direction_ids.as_str(),
            ctx.read_sensitive,
            sandbox,
        )
    }

    /// Builds a validated [`TenantPrologueCtx`] from a server-verified [`TenantCtx`] with
    /// explicit direction/sensitivity overrides (for tests or system workers).
    pub fn from_tenant_ctx(
        ctx: &TenantCtx,
        placement_epoch: i64,
        visible_direction_ids: impl Into<String>,
        read_sensitive: bool,
        sandbox: bool,
    ) -> Result<Self, PgStoreError> {
        let prologue = Self {
            tenant_id: ctx.tenant_id.to_string(),
            org_id: ctx.org_id.to_string(),
            actor_id: ctx.actor_id.to_string(),
            active_persona: canonicalize_active_persona(&ctx.active_role_id),
            visible_direction_ids: visible_direction_ids.into(),
            read_sensitive,
            sandbox,
            placement_epoch,
        };
        prologue.validate()?;
        Ok(prologue)
    }

    /// Validates all 8 GUC context fields fail-closed BEFORE checking out a connection from the pool.
    pub fn validate(&self) -> Result<(), PgStoreError> {
        PrefixedUlid::parse_with_prefix("ten", &self.tenant_id)
            .map_err(|e| PgStoreError::InvalidPrologue(format!("invalid tenant_id: {e}")))?;
        PrefixedUlid::parse_with_prefix("org", &self.org_id)
            .map_err(|e| PgStoreError::InvalidPrologue(format!("invalid org_id: {e}")))?;
        if !is_valid_actor_id(&self.actor_id) {
            return Err(PgStoreError::InvalidPrologue(format!(
                "invalid actor_id `{}` (expected usr_<ULID> or sys:<worker>)",
                self.actor_id
            )));
        }
        if !is_valid_persona(&self.active_persona) {
            return Err(PgStoreError::InvalidPrologue(format!(
                "invalid active_persona `{}`",
                self.active_persona
            )));
        }
        let dirs = self.visible_direction_ids.trim();
        if !dirs.is_empty() && dirs != "*" {
            for tok in dirs.split(',') {
                let t = tok.trim();
                PrefixedUlid::parse_with_prefix("dir", t).map_err(|e| {
                    PgStoreError::InvalidPrologue(format!(
                        "invalid visible_direction_ids entry `{t}`: {e}"
                    ))
                })?;
            }
        }
        if self.placement_epoch < 1 {
            return Err(PgStoreError::InvalidPrologue(format!(
                "placement_epoch must be >= 1, got {}",
                self.placement_epoch
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod authz_deadline_tests {
    use super::super::authz_valid_until_setting;

    #[test]
    fn writes_expire_one_timeout_after_start() {
        assert_eq!(
            authz_valid_until_setting(true, 1_000, 15_000, None),
            "16000"
        );
    }

    #[test]
    fn explicit_deadline_can_only_tighten() {
        assert_eq!(
            authz_valid_until_setting(true, 1_000, 15_000, Some(5_000)),
            "5000"
        );
        assert_eq!(
            authz_valid_until_setting(true, 1_000, 15_000, Some(99_000)),
            "16000"
        );
    }

    #[test]
    fn reads_set_no_deadline() {
        assert_eq!(authz_valid_until_setting(false, 1_000, 15_000, Some(5)), "");
    }

    #[test]
    fn deadline_saturates_instead_of_overflowing() {
        assert_eq!(
            authz_valid_until_setting(true, i64::MAX, 15_000, None),
            i64::MAX.to_string()
        );
    }
}
