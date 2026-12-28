//! Application services for GA qualification, reproducible builds, SBOM/SLSA, and lineage/review gates.

pub mod ancestor_and_double_review_verifier;
pub mod e2e_ga_3contour_runner;
pub mod oci_reproducible_builder;
pub mod sbom_and_license_auditor;
pub mod slsa_provenance_attester;
