//! Dual-DB (`PG 19.0 FORCE RLS` via `aifina_runtime` + `SQLite 3.54 STRICT`) integration tests for
//! 152-FZ PII Vault envelope encryption, per-subject-slot external keyring custody, versioned
//! blind indexes, consent-withdrawal vs explicit full-shredding, midnight-UTC boundary, concurrent
//! PG `FOR UPDATE` hold serialization, retention extension, `SOD-10`, and direct-SQL DB guards.

#[path = "pii_vault_hold_suites/envelope_and_blind_index.rs"]
mod envelope_and_blind_index;
#[path = "pii_vault_hold_suites/pg19_rls_and_concurrency.rs"]
mod pg19_rls_and_concurrency;
mod pii_vault_hold_helpers;
#[path = "pii_vault_hold_suites/sqlite_strict_lifecycle.rs"]
mod sqlite_strict_lifecycle;
