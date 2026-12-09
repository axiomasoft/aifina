//! Standalone EnterpriseData exchange.
use super::source_adapter::StagedAmounts;
use super::{DonorTopology, MigrationSourceAdapter, NormalizedImport};
use aifina_core::{CurrencyCode, PrefixedUlid};
use aifina_xml_xsd::{
    XmlXsdError,
    enterprise_data_stream::{EnterpriseKind, stream_enterprise_data},
};

/// EnterpriseData source with the donor's functional currency and topology.
pub struct EnterpriseDataAdapter<'a> {
    /// Original XML bytes, including their encoding declaration.
    pub xml: &'a [u8],
    /// Currency for documents without an explicit code.
    pub currency: CurrencyCode,
    /// Donor infobase arrangement.
    pub topology: DonorTopology,
}

impl MigrationSourceAdapter for EnterpriseDataAdapter<'_> {
    fn normalize(&self, org: &PrefixedUlid) -> Result<NormalizedImport, XmlXsdError> {
        let mut out = NormalizedImport::new(org, self.topology)?;
        stream_enterprise_data(self.xml, self.currency, |record| {
            let role = match record.kind {
                EnterpriseKind::Catalog => "catalog",
                EnterpriseKind::Document => "document",
            };
            out.stage(
                role,
                ("EnterpriseData.xml", out.objects.len()),
                &record,
                &record
                    .amount
                    .map_or(StagedAmounts::Empty {}, |amount| StagedAmounts::Document {
                        amount,
                    }),
            )?;
            out.objects.push(record);
            Ok(())
        })?;
        Ok(out)
    }
}
