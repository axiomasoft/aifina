//! Domain parsers that run inside the isolated `aifina-parser-worker` process, and the host-side
//! calls that dispatch to them. Composes the domain-agnostic `aifina-parser-sandbox` with
//! `aifina-migration`.

pub mod migration_ingest;

use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_migration::ingest::{DonorTopology, staging::Document};
use aifina_parser_sandbox::worker::WorkerExtension;
use serde::{Deserialize, Serialize};

/// `WorkerRequest::Extension` kind that normalizes one immutable migration document.
pub const NORMALIZE_MIGRATION: &str = "normalize_migration";

/// Parameters of [`NORMALIZE_MIGRATION`]; the document bytes travel in the frame body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizeMigration {
    /// Authenticated organization supplied by the host.
    pub org: PrefixedUlid,
    /// Selected grammar.
    pub document: Document,
    /// Fallback topology for files without manifests.
    pub topology: DonorTopology,
}

/// Worker-side migration normalizer.
pub struct MigrationExtension;

impl WorkerExtension for MigrationExtension {
    fn handle(
        &self,
        kind: &str,
        params: &serde_json::Value,
        body: &[u8],
    ) -> Option<Result<serde_json::Value, ProblemDetails>> {
        if kind != NORMALIZE_MIGRATION {
            return None;
        }
        let invalid = || {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "invalid migration source",
            )
        };
        let result = NormalizeMigration::deserialize(params)
            .map_err(|_| invalid())
            .and_then(|request| {
                aifina_migration::ingest::staging::project(
                    request.document,
                    request.topology,
                    &request.org,
                    body,
                )
                .map_err(|_| invalid())
            })
            .and_then(|projection| serde_json::to_value(projection).map_err(|_| invalid()));
        Some(result)
    }
}
