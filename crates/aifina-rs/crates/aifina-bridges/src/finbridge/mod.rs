//! Billium accounting facts authenticated against a caller's trusted source.

mod adapters;
mod application;
mod domain;

pub use adapters::TrustedSource;
pub use application::FactValidator;
pub use domain::{
    FactDetails, FactError, FactType, ServicePeriod, SettledAdvance, TaxContext, ValidatedFact,
};

#[cfg(test)]
mod tests;
