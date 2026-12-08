use super::*;
use aifina_core::{CurrencyCode, Money};

impl TryFrom<MoneyDto> for Money {
    type Error = String;

    fn try_from(dto: MoneyDto) -> Result<Self, Self::Error> {
        if dto.minor.is_empty()
            || dto.minor.contains('.')
            || dto.minor.contains('e')
            || dto.minor.contains('E')
            || (dto.minor.starts_with('0') && dto.minor.len() > 1)
            || dto.minor.starts_with("-0")
        {
            return Err("aifina.core.non_canonical_money_string".to_owned());
        }
        let minor = dto
            .minor
            .parse::<i64>()
            .map_err(|_| "aifina.core.money_i64_overflow".to_owned())?;
        let currency = CurrencyCode::parse(&dto.currency)
            .map_err(|_| "aifina.core.invalid_iso4217_currency".to_owned())?;
        Self::new(minor, currency).map_err(|_| "aifina.core.money_out_of_gl_range".to_owned())
    }
}

impl From<Money> for MoneyDto {
    fn from(m: Money) -> Self {
        Self {
            minor: m.minor.to_string(),
            currency: m.currency.as_str().to_owned(),
        }
    }
}

impl ProblemDetailsDto {
    /// Helper constructor for local bridge RFC 9457 errors.
    #[frb(ignore)]
    #[must_use]
    pub fn from_parts(
        status: u16,
        problem_type: &str,
        code: &str,
        title: &str,
        detail: String,
        hint: Option<String>,
    ) -> Self {
        Self {
            r#type: problem_type.to_owned(),
            code: code.to_owned(),
            status,
            title: title.to_owned(),
            detail,
            hint,
            instance: "local".to_owned(),
            trace_id: "local".to_owned(),
            field_errors: Vec::new(),
        }
    }
}

impl KeystoreUnlockCredential {
    /// Constructs a `SLOT_1_OS_VAULT` unlock credential.
    #[frb(ignore)]
    #[must_use]
    pub const fn os_vault() -> Self {
        Self {
            kind: KeystoreUnlockKind::OsVault,
            password: None,
            mnemonic_24_words: None,
            new_master_password: None,
            rebind_os_vault: false,
        }
    }

    /// Constructs a `SLOT_2_MASTER_PASSWORD` unlock credential.
    #[frb(ignore)]
    #[must_use]
    pub const fn master_password(password: String, rebind_os_vault: bool) -> Self {
        Self {
            kind: KeystoreUnlockKind::MasterPassword,
            password: Some(password),
            mnemonic_24_words: None,
            new_master_password: None,
            rebind_os_vault,
        }
    }

    /// Constructs a `SLOT_3_RECOVERY_MNEMONIC` unlock credential.
    #[frb(ignore)]
    #[must_use]
    pub const fn recovery_mnemonic(
        mnemonic_24_words: String,
        new_master_password: Option<String>,
        rebind_os_vault: bool,
    ) -> Self {
        Self {
            kind: KeystoreUnlockKind::RecoveryMnemonic,
            password: None,
            mnemonic_24_words: Some(mnemonic_24_words),
            new_master_password,
            rebind_os_vault,
        }
    }
}
