//! Alfa statement selection codes, retained as numeric wire values.

use crate::engines::bank::BankDataError;
use serde::{Deserialize, Serialize};

/// Checked Alfa StatementType (0, 1 or 2), independent of a line's debit/credit direction.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct StatementType(u8);

impl TryFrom<u8> for StatementType {
    type Error = BankDataError;

    fn try_from(code: u8) -> Result<Self, Self::Error> {
        match code {
            0..=2 => Ok(Self(code)),
            _ => Err(BankDataError::StatementType(code)),
        }
    }
}
