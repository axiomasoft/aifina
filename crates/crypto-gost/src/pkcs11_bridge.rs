//! Isolated hardware PKCS#11 bridge (`cryptoki >= 0.12.1`, feature `pkcs11-hardware`) for Desktop
//! and On-Prem GOST hardware tokens (e.g. Rutoken ECP 3.0 `librtpkcs11ecp.so` / `rtPKCS11ECP.dll`).
//!
//! PIN buffers are wrapped in `ZeroizeOnDrop` so secrets are zeroized immediately after token
//! authentication regardless of success or error.

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// FFI status code for hardware PKCS#11 token errors (`AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE = 43`).
pub const AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE: i32 = 43;

/// Errors originating from the PKCS#11 hardware token bridge.
#[derive(Debug, Error)]
pub enum Pkcs11BridgeError {
    /// Hardware PKCS#11 feature not compiled into this build.
    #[error("pkcs11-hardware feature is disabled in this build")]
    FeatureDisabled,

    /// Shared PKCS#11 module failed to load or initialize.
    #[error("PKCS#11 module load/init failed: {0}")]
    ModuleInitFailed(String),

    /// Token slot, login, or signing session error.
    #[error("PKCS#11 token operation failed: {0}")]
    TokenOperationFailed(String),
}

impl Pkcs11BridgeError {
    /// Maps this error to `AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE (43)`.
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE
    }
}

/// Zeroizing wrapper for a hardware token user PIN.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct ZeroizingPin(String);

impl ZeroizingPin {
    /// Creates a new zeroizing PIN wrapper.
    #[must_use]
    pub fn new(pin: String) -> Self {
        Self(pin)
    }

    /// Borrows the PIN string slice for token authentication.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Discovered PKCS#11 hardware token slot descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pkcs11SlotSummary {
    /// Numeric PKCS#11 slot ID.
    pub slot_id: u64,
    /// Token label (trimmed).
    pub token_label: String,
    /// Token manufacturer ID (trimmed).
    pub manufacturer_id: String,
    /// Token serial number (trimmed).
    pub serial_number: String,
}

/// Hardware PKCS#11 bridge for Desktop/On-Prem GOST tokens (`librtpkcs11ecp`).
pub struct Pkcs11TokenBridge {
    #[cfg(feature = "pkcs11-hardware")]
    ctx: cryptoki::context::Pkcs11,
    module_path: String,
}

impl Pkcs11TokenBridge {
    /// Dynamically loads and initializes a PKCS#11 provider shared library (e.g. `librtpkcs11ecp.so`).
    pub fn load(module_path: &Path) -> Result<Self, Pkcs11BridgeError> {
        #[cfg(feature = "pkcs11-hardware")]
        {
            use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
            if !module_path.exists() {
                return Err(Pkcs11BridgeError::ModuleInitFailed(format!(
                    "PKCS#11 library not found at '{}'",
                    module_path.display()
                )));
            }
            let ctx = Pkcs11::new(module_path).map_err(|err| {
                Pkcs11BridgeError::ModuleInitFailed(format!(
                    "failed to load PKCS#11 module '{}': {err}",
                    module_path.display()
                ))
            })?;
            ctx.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK))
                .map_err(|err| {
                    Pkcs11BridgeError::ModuleInitFailed(format!("C_Initialize failed: {err}"))
                })?;
            Ok(Self {
                ctx,
                module_path: module_path.display().to_string(),
            })
        }

        #[cfg(not(feature = "pkcs11-hardware"))]
        {
            let _ = module_path;
            Err(Pkcs11BridgeError::FeatureDisabled)
        }
    }

    /// Returns the loaded PKCS#11 provider path.
    #[must_use]
    pub fn module_path(&self) -> &str {
        &self.module_path
    }

    /// Enumerates all initialized hardware token slots currently inserted.
    pub fn list_token_slots(&self) -> Result<Vec<Pkcs11SlotSummary>, Pkcs11BridgeError> {
        #[cfg(feature = "pkcs11-hardware")]
        {
            let slots = self.ctx.get_slots_with_initialized_token().map_err(|err| {
                Pkcs11BridgeError::TokenOperationFailed(format!("C_GetSlotList failed: {err}"))
            })?;
            let mut out = Vec::with_capacity(slots.len());
            for slot in slots {
                let info = self.ctx.get_token_info(slot).map_err(|err| {
                    Pkcs11BridgeError::TokenOperationFailed(format!(
                        "C_GetTokenInfo({slot:?}) failed: {err}"
                    ))
                })?;
                out.push(Pkcs11SlotSummary {
                    slot_id: slot.id(),
                    token_label: info.label().trim().to_owned(),
                    manufacturer_id: info.manufacturer_id().trim().to_owned(),
                    serial_number: info.serial_number().trim().to_owned(),
                });
            }
            Ok(out)
        }

        #[cfg(not(feature = "pkcs11-hardware"))]
        {
            Err(Pkcs11BridgeError::FeatureDisabled)
        }
    }

    /// Opens a read-only authenticated token session using a zeroizing PIN buffer, executes `op`,
    /// and logs out before dropping the session.
    #[cfg(feature = "pkcs11-hardware")]
    pub fn with_authenticated_session<F, T>(
        &self,
        slot_id: u64,
        pin: ZeroizingPin,
        op: F,
    ) -> Result<T, Pkcs11BridgeError>
    where
        F: FnOnce(&cryptoki::session::Session) -> Result<T, Pkcs11BridgeError>,
    {
        use cryptoki::session::UserType;
        use cryptoki::types::AuthPin;

        let slot = cryptoki::slot::Slot::try_from(slot_id).map_err(|err| {
            Pkcs11BridgeError::TokenOperationFailed(format!("invalid slot id {slot_id}: {err}"))
        })?;
        let session = self.ctx.open_ro_session(slot).map_err(|err| {
            Pkcs11BridgeError::TokenOperationFailed(format!("C_OpenSession failed: {err}"))
        })?;

        let auth_pin = AuthPin::new(pin.as_str().into());
        drop(pin);

        session
            .login(UserType::User, Some(&auth_pin))
            .map_err(|err| {
                Pkcs11BridgeError::TokenOperationFailed(format!("C_Login failed: {err}"))
            })?;
        drop(auth_pin);

        let result = op(&session);
        let _ = session.logout();
        result
    }
}
