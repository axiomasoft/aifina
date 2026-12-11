//! Join standard EnterpriseData and trial-balance exports without an extractor.
use aifina_core::{CurrencyCode, PrefixedUlid};
use aifina_xml_xsd::{
    XmlXsdError, ZipGuardPolicy, onec_osv_xlsx_normalizer::normalize_osv_xlsx, stream_zip_entries,
};
use std::borrow::Cow;

use super::{
    DonorTopology, EnterpriseDataAdapter, MigrationSourceAdapter, NormalizedImport,
    source_adapter::invalid,
};
use crate::OsvBalanceRow;

/// Either loose XML/XLSX exports or a data_dump.zip carrying the XML and optional XLSX.
pub struct ZeroEpfBundleAdapter<'a> {
    /// EnterpriseData.xml or the original data_dump.zip bytes.
    pub exchange: &'a [u8],
    /// Separately supplied OSV workbook, if absent from the archive.
    pub osv_xlsx: Option<&'a [u8]>,
    /// Donor topology.
    pub topology: DonorTopology,
}

impl MigrationSourceAdapter for ZeroEpfBundleAdapter<'_> {
    fn normalize(&self, org: &PrefixedUlid) -> Result<NormalizedImport, XmlXsdError> {
        let mut workbook = self.osv_xlsx.map(Cow::Borrowed);
        let mut xml = None;
        if self.exchange.starts_with(b"PK\x03\x04") {
            stream_zip_entries(
                self.exchange,
                &ZipGuardPolicy::afmig_strict(),
                |meta, reader| {
                    let name = meta
                        .name
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let slot = if name == "enterprisedata.xml" {
                        &mut xml
                    } else if name.ends_with(".xlsx") {
                        &mut workbook
                    } else {
                        return Ok(());
                    };
                    if slot.is_some() {
                        return Err(invalid("ambiguous bundle member"));
                    }
                    let mut bytes = Vec::new();
                    reader
                        .read_to_end(&mut bytes)
                        .map_err(|_| invalid("unreadable bundle member"))?;
                    *slot = Some(Cow::Owned(bytes));
                    Ok(())
                },
            )?;
        } else {
            xml = Some(Cow::Borrowed(self.exchange));
        }
        let xml = xml
            .as_deref()
            .ok_or_else(|| invalid("missing EnterpriseData.xml"))?;
        let mut out = EnterpriseDataAdapter {
            xml,
            currency: CurrencyCode::RUB,
            topology: self.topology,
        }
        .normalize(org)?;
        let sheet = workbook
            .as_deref()
            .ok_or_else(|| invalid("missing OSV workbook"))?;
        append_workbook(&mut out, sheet)?;
        Ok(out)
    }
}

pub(super) fn append_workbook(out: &mut NormalizedImport, sheet: &[u8]) -> Result<(), XmlXsdError> {
    for (ordinal, line) in normalize_osv_xlsx(sheet)?.into_iter().enumerate() {
        let [[od, oc], [td, tc], [cd, cc]] = line.balances;
        out.stage_osv(
            ("osv.xlsx", ordinal),
            OsvBalanceRow {
                account: line.account,
                subconto: String::new(),
                opening_debit_minor: od,
                opening_credit_minor: oc,
                turnover_debit_minor: td,
                turnover_credit_minor: tc,
                closing_debit_minor: cd,
                closing_credit_minor: cc,
            },
            &(),
        )?;
    }
    Ok(())
}
