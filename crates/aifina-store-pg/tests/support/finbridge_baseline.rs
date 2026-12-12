use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Installed {
    Quarantine,
    Receipts,
}

impl Installed {
    pub(crate) fn baseline(self) -> Result<String, Box<dyn std::error::Error>> {
        let (bytes, sha256): (&[u8], _) = match self {
            Self::Quarantine => (
                include_bytes!("../../sql/finbridge/tests/installed_quarantine.zip"),
                "4518edc2d40511c8a8b856427de2daf610f6d2244618e3e0ade8f1105951d787",
            ),
            Self::Receipts => (
                include_bytes!("../../sql/finbridge/tests/installed_receipts.zip"),
                "58edfb071a4ad2f59141093fc4b0b00a0dd658b230454d90f571fc6a56589af8",
            ),
        };
        let mut ddl = String::new();
        zip::ZipArchive::new(Cursor::new(bytes))?
            .by_name("baseline.sql")?
            .read_to_string(&mut ddl)?;
        assert_eq!(hex::encode(Sha256::digest(&ddl)), sha256);
        Ok(ddl)
    }
}
