//! Live PG 19 + Axum 0.8 PITR split-brain prevention, cloned DB fence, external anchors,
//! `ClaimDisasterRecoveryWriterCommand`, `423 aifina.sys.fenced_reconciliation`, and
//! `409 WRITER_SUPERSEDED_BY_RECOVERY` E2E suite.

#![forbid(unsafe_code)]

#[path = "pitr_split_brain/fixtures.rs"]
mod fixtures;
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
#[path = "support/pg_database.rs"]
mod pg_database;

#[path = "pitr_split_brain/pitr_dr_promotion.rs"]
mod pitr_dr_promotion;

#[path = "pitr_split_brain/anchors_and_dispatch.rs"]
mod anchors_and_dispatch;
