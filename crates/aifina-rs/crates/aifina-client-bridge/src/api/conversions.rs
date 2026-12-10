use super::*;
use aifina_core::Money;

impl From<MoneyDto> for aifina_ports::wire::MoneyDto {
    fn from(dto: MoneyDto) -> Self {
        Self {
            currency: dto.currency,
            minor: dto.minor,
        }
    }
}

impl From<aifina_ports::wire::MoneyDto> for MoneyDto {
    fn from(dto: aifina_ports::wire::MoneyDto) -> Self {
        Self {
            minor: dto.minor,
            currency: dto.currency,
        }
    }
}

impl TryFrom<MoneyDto> for Money {
    type Error = String;

    /// Validate through the shared wire DTO so the bridge and the HTTP API accept the same strings.
    fn try_from(dto: MoneyDto) -> Result<Self, Self::Error> {
        Self::try_from(aifina_ports::wire::MoneyDto::from(dto))
    }
}

impl From<Money> for MoneyDto {
    fn from(m: Money) -> Self {
        aifina_ports::wire::MoneyDto::from(m).into()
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

impl std::fmt::Debug for KeystoreUnlockCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = |secret: &Option<String>| secret.as_ref().map(|_| "<redacted>");
        f.debug_struct("KeystoreUnlockCredential")
            .field("kind", &self.kind)
            .field("password", &redacted(&self.password))
            .field("mnemonic_24_words", &redacted(&self.mnemonic_24_words))
            .field("new_master_password", &redacted(&self.new_master_password))
            .field("rebind_os_vault", &self.rebind_os_vault)
            .finish()
    }
}

#[cfg(test)]
mod credential_debug_tests {
    use super::KeystoreUnlockCredential;

    #[test]
    fn debug_never_prints_unlock_secrets() {
        let credential = KeystoreUnlockCredential::recovery_mnemonic(
            "abandon ability able about above absent absorb abstract".to_owned(),
            Some("correct horse battery staple".to_owned()),
            false,
        );
        let master =
            KeystoreUnlockCredential::master_password("master-password-sentinel".to_owned(), true);
        let printed = format!("{credential:?} {master:?}");
        assert!(!printed.contains("master-password-sentinel"));
        assert!(!printed.contains("abandon") && !printed.contains("horse"));
        assert!(printed.contains("<redacted>"));
    }
}
