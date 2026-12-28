//! Tenancy guards and Art. 86 NK RF tax-hygiene enforcement (`ADR-010 §4`, `SOD-08`).

pub mod tax_hygiene_art86_guard;

pub use tax_hygiene_art86_guard::{
    ClientDirectEgressPolicy, EgressMode, EgressRouteRequest, PartnerClientGrantRecord,
    SessionHygieneTracker, SignableTarget, SodGovernanceMode, TaxHygieneAdvisorySignal,
    TaxHygieneArt86Guard, TreasurerSessionObservation,
};
