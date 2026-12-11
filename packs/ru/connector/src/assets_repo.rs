//! Temporary re-exports for asset SQL adapters (moved to `aifina_assets::adapters::sql`).
pub use aifina_assets::adapters::sql::{
    close_period, command, command_ability, lease, load_schedules, query, query_ability,
};
use aifina_core::{ProblemDetails, TenantCtx};

/// Enforce whole-register access before accepting a new command or replaying its receipt.
pub fn check_register_scope(ctx: &TenantCtx, key: &str) -> Result<(), ProblemDetails> {
    if aifina_assets::adapters::sql::command_ability(key).is_some()
        || aifina_pack_ru_bank::storage::command_ability(key).is_some()
    {
        aifina_pack_ru_bank::storage::full_scope(ctx)?;
    }
    Ok(())
}
