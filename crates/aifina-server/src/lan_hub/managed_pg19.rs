//! Provision once, keeping the installer credential out of the long-lived API.
use super::{Result, publish, secret};
use aifina_store_pg::control_plane::office::{OFFICE_ROLES, OfficePlacement, provision_office};
use std::path::Path;
pub(super) async fn provision(
    home: &Path,
    ctx: &aifina_core::TenantCtx,
    placement: OfficePlacement<'_>,
) -> Result<bool> {
    let mut passwords = [const { String::new() }; 4];
    for (role, password) in OFFICE_ROLES.into_iter().zip(&mut passwords) {
        let path = home.join(role);
        if !path.try_exists()? {
            publish(&path, secret()?.as_bytes())?;
        }
        *password = std::fs::read_to_string(path)?;
    }
    provision_office(
        placement,
        ctx,
        &std::env::var("AIFINA_LAN_PG_PASSWORD")?,
        &passwords,
        jiff::Timestamp::now().as_millisecond(),
    )
    .await
}
