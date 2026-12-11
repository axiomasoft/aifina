//! Assemble a port attachment from the representative's previously signed power of attorney.

use aifina_core::ProblemDetails;
use aifina_ports::{MchdAttachment, TaxAgency};

use super::invalid;

/// MChD authority and schema family used by the submission operator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MchdFormat {
    /// FNS format 5.02.
    Fns502,
    /// FNS format 5.03.
    Fns503,
    /// Cross-agency 003 unified power of attorney.
    Emchd003,
    /// Social Fund format 2.0.
    Sfr20,
}

impl MchdFormat {
    /// Packages original signed bytes without reserializing the signed XML.
    pub fn attachment(
        self,
        agency: TaxAgency,
        guid: &str,
        xml_bytes: Vec<u8>,
        signature_bytes: Vec<u8>,
    ) -> Result<MchdAttachment, ProblemDetails> {
        let version = match (self, agency) {
            (Self::Fns502, TaxAgency::Fns) => "FNS_5_02",
            (Self::Fns503, TaxAgency::Fns) => "FNS_5_03",
            (Self::Emchd003, _) => "EMCHD_1_003",
            (Self::Sfr20, TaxAgency::Sfr) => "SFR_2_0",
            _ => return Err(invalid("MChD format does not match submission agency")),
        };
        if guid.len() != 36
            || !guid.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(invalid("MChD requires a hyphenated GUID"));
        }
        if xml_bytes.is_empty() || signature_bytes.is_empty() {
            return Err(invalid("MChD XML and detached signature are required"));
        }
        Ok(MchdAttachment {
            mchd_guid: guid.to_owned(),
            format_version: version.to_owned(),
            xml_bytes,
            signature_bytes,
        })
    }
}
