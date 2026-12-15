//! Live PG 19 + SQLite + Axum 0.8 Online `ModeMigration` (`<= 4 s` cutover, all 5 directions,
//! crash recovery, fault injection, Merkle BLAKE3 + JCS parity, offline sync, and resumable CAS).

#![forbid(unsafe_code)]

#[path = "../../aifina-api/tests/support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/seated_http.rs"]
mod seated_http;
pub mod support;

#[path = "online_mode_migration_cutover/fixtures.rs"]
mod fixtures;

#[path = "online_mode_migration_cutover/coordinator_lock.rs"]
mod coordinator_lock;

#[path = "online_mode_migration_cutover/directions_and_privileges.rs"]
mod directions_and_privileges;

#[path = "online_mode_migration_cutover/snapshot_cdc_recovery.rs"]
mod snapshot_cdc_recovery;

#[path = "online_mode_migration_cutover/cutover_live_http.rs"]
mod cutover_live_http;

#[path = "online_mode_migration_cutover/faults_and_jcs.rs"]
mod faults_and_jcs;

#[path = "online_mode_migration_cutover/offline_sync_cas.rs"]
mod offline_sync_cas;
