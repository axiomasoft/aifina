//! Pure projections for the three 1C migration channels.
pub mod afmig_adapter;
pub mod enterprise_data_adapter;
pub mod operational_first_synthesizer;
pub mod source_adapter;
pub mod zero_epf_bundle_adapter;

pub use afmig_adapter::AfmigAdapter;
pub use enterprise_data_adapter::EnterpriseDataAdapter;
pub use operational_first_synthesizer::{
    OperationalFirstSynthesizer, OperationalPosition, PositionKind,
};
pub use source_adapter::{
    DonorTopology, ImpBatch, ImpRow, MigrationSourceAdapter, NormalizedImport, PiiArchiveRoute,
};
pub use zero_epf_bundle_adapter::ZeroEpfBundleAdapter;

pub mod staging;
