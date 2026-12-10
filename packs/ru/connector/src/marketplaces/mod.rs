//! One-request seller report intake. Construct the cabinet from authorized tenant configuration.
mod intake;
mod profiles;
#[cfg(test)]
mod tests;

pub use aifina_config_marketplaces::report::Report;
use aifina_config_marketplaces::{invalid, report::*, require};
use aifina_core::{CurrencyCode, ProblemDetails, TenantCtx, WireMoney};
use aifina_parser_sandbox::{
    MAX_IPC_FRAME_BYTES, SandboxedParserHost, tabular_batch::WorkbookFormat,
};
use aifina_ports::{CommandBus, EgressPort, FileCustodyPort, SandboxQuota};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, ProblemDetails>;

/// A seller profile and its report-specific routing parameters.
#[derive(Clone, Debug)]
pub enum Profile {
    /// Sales report, either ordinary or buyout.
    Wb,
    /// Daily accruals and monthly realization.
    Ozon,
    /// Generated report, trusted business and campaign identifiers.
    Ym(String, String, String),
}

/// Trusted cabinet configuration, shared across report steps to enforce its request window.
pub type Cabinet = aifina_config_marketplaces::SellerCabinet<Profile>;
/// Resume point for one request or poll; preserve alongside its cabinet and report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cursor {
    /// Discover report metadata.
    #[default]
    Start,
    /// Offset in the report list.
    List(usize),
    /// Detail cursor and expiry (epoch seconds).
    Rows(String, i64),
    /// Fetch realization control totals.
    Realization,
    /// Generated report ID and next poll time (epoch seconds).
    Poll(String, i64),
    /// Approved report download URL.
    Download(String),
    /// Last batch acknowledged.
    Complete,
}
/// Production boundaries for a single-page import.
pub struct Intake<'a> {
    /// Controlled cabinet-authenticated HTTPS gateway.
    pub egress: &'a dyn EgressPort,
    /// Immutable original storage.
    pub custody: &'a dyn FileCustodyPort,
    /// Stage command receiver.
    pub bus: &'a dyn CommandBus,
    /// Isolated workbook worker.
    pub sandbox: &'a SandboxedParserHost,
    /// Caller ceilings.
    pub quota: &'a SandboxQuota,
}
