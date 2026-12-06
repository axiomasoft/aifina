# P6.3 · Материал #25 — `aifina-crypto-gost` (`libcades_ffi.rs <= 200 LOC`), ФСБ-гейт СКЗИ, Browser Plug-in `nmcades` MV3, CI `gost-provider` + `CryptCP 5.0` и 7-шаговый `mchd_003_validator.rs <= 250 LOC`

> **Карточка задачи:** [`P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md`](../../P6.3-split-gost-ukep-cades-x-long-and-7step-mchd003.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§1–§2) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `libcades_ffi.rs` — единственный `unsafe`-файл крейта (`<= 200 LOC`), `mchd_003_validator.rs <= 250 LOC`, `0` `gost3410`, `0` `.unwrap()`/`.expect()`, `0` `f32`/`f64`, `0` ПДн мимо `pii_vault_subject` (`L16`), `cryptoki >= 0.12.1` (RUSTSEC-2026-0286), `0` `dart:ffi`, `0` `any` в TS.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P6.3`
| Файл | Назначение | Жёсткий бюджет / инвариант |
|---|---|---|
| `crates/aifina-rs/crates/aifina-crypto-gost/build.rs` | Статическая проверка `sizeof(WCHAR)`, хвостовых аргументов `CadesSignHash`, `CADES_VERIFY_SUCCESS` и `CADES_A` по локальному `/opt/cprocsp/include/pki/cades.h` и `CSP_WinDef.h` | Сбой компиляции при расхождении ABI |
| `crates/aifina-rs/crates/aifina-crypto-gost/src/libcades_ffi.rs` | Единственный `unsafe`-файл крейта: `OnceLock<Result<CadesSymbols, String>>` (CPCSP-15604), `extern "system"`, `WChar = u16/u32`, RAII `BlobGuard` / `InfoGuard` | **Строго `<= 200 LOC`**, `0` `.unwrap()`/`.expect()` |
| `crates/aifina-rs/crates/aifina-crypto-gost/src/provider_cryptopro.rs` | `CryptoProvider` поверх `libcades` / DSS 2.0 (`>= 2.0.5153`) + `cryptoki >= 0.12.1` + **ФСБ-гейт СКЗИ** (`422 urn:aifina:problem:crypto:expired-skzi`) + проверка лицензий TSP/OCSP Client 2.0 | `#![forbid(unsafe_code)]`; `0` тихой деградации до `CAdES-T` |
| `crates/aifina-rs/crates/aifina-crypto-gost/src/cms_inspector.rs` | Независимая инспекция DER/CMS и X.509 (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`, `sha1 >= 0.11`, `zeroize`) — атрибуты `.21..25` и `ATSHashIndexV3` | `#![forbid(unsafe_code)]`; `0` самописной ГОСТ-математики |
| `crates/aifina-rs/crates/aifina-crypto-gost/src/provider_openssl_ci.rs` | Test-only CI-провайдер поверх **OpenSSL 3.5 LTS + `gost-provider v3.0.5`** (RFC 9337/9548) | Запрещён в prod РФ-контуре (`#[cfg(any(test, feature = "ci-openssl-gost"))]`) |
| `crates/aifina-rs/crates/aifina-crypto-gost/tests/cryptcp_cades_crosstest.rs` | Обязательный живой cross-test `CAdES-X Long Type 1` и `CAdES-A` с `CryptCP 5.0` (`>= 5.0.13600`) | Проверка взаимосовместимости с `cryptcp -verify -detached` |
| `packs/ru/connector/src/mchd_003_validator.rs` | 7-шаговый fail-closed валидатор `EMCHD_1` (`003`, Приказ № 1001, 3-польный ЦПРР, TTL=0 `ACTIVE` / `<= 300s` фон, ЕГРЮЛ 2026) | **Строго `<= 250 LOC`**, `#![forbid(unsafe_code)]` |
| `apps/aifina-web/src/crypto/ukepSignerClient.ts` | Тонкий React 19 / TS загрузчик vendored `cadesplugin_api.js >= 2.4.2` (SRI) + Trusted Types `default` + `SignHash` `CAdES-BES` | `strict: true`, `0` `any`, `0` `number` для денег |

### 1.2. Зафиксированные пины (`crates/aifina-crypto-gost/Cargo.toml`)
```toml
[features]
default            = ["rustcrypto-inspect"]
rustcrypto-inspect = []
pkcs11-hardware    = ["dep:cryptoki"]
cryptopro-libcades = ["dep:libloading"]
ci-openssl-gost    = [] # Строго test/CI профиль (OpenSSL 3.5 LTS + gost-provider v3.0.5)

[dependencies]
aifina-core = { workspace = true }
aifina-ports = { workspace = true }
cryptoki    = { workspace = true, optional = true } # >= 0.12.1 (closes RUSTSEC-2026-0286)
libloading  = { version = "0.8", optional = true }
cms         = { workspace = true }                  # >= 0.2.3
x509-cert   = { workspace = true }                  # >= 0.3.1
der         = { workspace = true }                  # >= 0.8.3
streebog    = { workspace = true }                  # >= 0.11
sha1        = { workspace = true }                  # >= 0.11
zeroize     = { workspace = true }                  # >= 1.8 (features = ["derive"])
jiff        = { workspace = true }                  # 0.2 (0 chrono!)
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Единственный `unsafe`-файл `libcades_ffi.rs` (`188 LOC <= 200 LOC`, `0` `.unwrap()`/`.expect()`)
```rust
// crates/aifina-rs/crates/aifina-crypto-gost/src/libcades_ffi.rs
#![allow(non_camel_case_types, clippy::too_many_arguments)]
#![deny(unsafe_code)] // Узкое перекрытие workspace forbid только в этом файле!

use std::ffi::{CStr, c_char, c_void};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

pub type BOOL = i32;
pub type DWORD = u32;
#[cfg(windows)]
pub type WChar = u16;
#[cfg(not(windows))]
pub type WChar = u32; // Статически сверяется с sizeof(WCHAR) из cades.h в build.rs!

pub const X509_PK7_ENCODING: DWORD = 0x0000_0001 | 0x0001_0000;
pub const CADES_BES: DWORD = 0x0000_0001;
pub const CADES_T: DWORD = 0x0000_0005;
pub const CADES_X_LONG_TYPE_1: DWORD = 0x0000_005D;
pub const CADES_A: DWORD = 0x0000_00DD;
pub const CADES_VERIFY_SUCCESS: DWORD = 0x0000_0000;
pub const CADES_SKIP_IE_PROXY: DWORD = 0x0000_0004;
pub const OID_PKCS7_DATA: &CStr = c"1.2.840.113549.1.7.1";
pub const OID_GOST_2012_256: &CStr = c"1.2.643.7.1.1.2.2";

#[repr(C)] pub struct CryptDataBlob { pub cb_data: DWORD, pub pb_data: *mut u8 }
#[repr(C)] pub struct CryptAlgorithmIdentifier { pub psz_obj_id: *const c_char, pub parameters: CryptDataBlob }
#[repr(C)] pub struct CryptSignMessagePara {
    pub cb_size: DWORD, pub dw_msg_encoding_type: DWORD, pub p_signing_cert: *const c_void,
    pub hash_algorithm: CryptAlgorithmIdentifier, pub pv_hash_aux_info: *const c_void,
    pub c_msg_cert: DWORD, pub rgp_msg_cert: *const *const c_void, pub c_msg_crl: DWORD,
    pub rgp_msg_crl: *const *const c_void, pub c_auth_attr: DWORD, pub rg_auth_attr: *const c_void,
    pub c_unauth_attr: DWORD, pub rg_unauth_attr: *const c_void, pub dw_flags: DWORD, pub dw_inner_content_type: DWORD,
}
#[repr(C)] pub struct CryptVerifyMessagePara {
    pub cb_size: DWORD, pub dw_msg_and_cert_encoding_type: DWORD, pub h_crypt_prov: usize,
    pub pfn_get_signer_certificate: *const c_void, pub pv_get_arg: *const c_void,
}
#[repr(C)] pub struct CadesServiceConnectionPara { pub dw_size: DWORD, pub wsz_uri: *const WChar, pub p_auth_para: *const c_void }
#[repr(C)] pub struct CadesSignPara {
    pub dw_size: DWORD, pub dw_cades_type: DWORD, pub p_signer_cert: *const c_void,
    pub sz_hash_algorithm: *const c_char, pub h_additional_store: *mut c_void,
    pub p_tsp_connection_para: *const CadesServiceConnectionPara, pub p_proxy_para: *const c_void,
    pub p_cades_extra_para: *mut c_void, pub c_additional_ocsp: DWORD, pub rg_additional_ocsp: *const *const WChar,
}
#[repr(C)] pub struct CadesSignMessagePara { pub dw_size: DWORD, pub p_sign_message_para: *const CryptSignMessagePara, pub p_cades_sign_para: *const CadesSignPara }
#[repr(C)] pub struct CadesEnhanceMessagePara { pub dw_size: DWORD, pub dw_msg_encoding_type: DWORD, pub p_cades_sign_para: *const CadesSignPara }
#[repr(C)] pub struct CadesVerificationPara {
    pub dw_size: DWORD, pub p_message_content_hash: *const c_void, pub p_proxy_para: *const c_void,
    pub h_store: *mut c_void, pub b_reserved2: BOOL, pub p_reserved3: *mut c_void, pub dw_cades_type: DWORD, pub dw_flags: DWORD,
}
#[repr(C)] pub struct CadesVerifyMessagePara { pub dw_size: DWORD, pub p_verify_message_para: *const CryptVerifyMessagePara, pub p_cades_verify_para: *const CadesVerificationPara }
#[repr(C)] pub struct CadesVerificationInfo {
    pub dw_size: DWORD, pub dw_status: DWORD, pub p_signer_cert: *const c_void,
    pub p_signing_time: *const u64, pub p_reserved: *const u64, pub p_sig_ts_time: *const u64,
}

type FnSignMsg = unsafe extern "system" fn(*const CadesSignMessagePara, BOOL, DWORD, *const *const u8, *const DWORD, *mut *mut CryptDataBlob) -> BOOL;
type FnSignHash = unsafe extern "system" fn(*const CadesSignMessagePara, *const u8, DWORD, *const c_char, *mut *mut CryptDataBlob) -> BOOL;
type FnEnhMsg = unsafe extern "system" fn(*const CadesEnhanceMessagePara, DWORD, *const u8, DWORD, *mut *mut CryptDataBlob) -> BOOL;
type FnEnhAll = unsafe extern "system" fn(*const CadesEnhanceMessagePara, *const u8, DWORD, *mut *mut CryptDataBlob) -> BOOL;
type FnVerDet = unsafe extern "system" fn(*const CadesVerifyMessagePara, DWORD, *const u8, DWORD, DWORD, *const *const u8, *const DWORD, *mut *mut CadesVerificationInfo) -> BOOL;
type FnFreeBlob = unsafe extern "system" fn(*mut CryptDataBlob) -> BOOL;
type FnFreeInfo = unsafe extern "system" fn(*mut CadesVerificationInfo) -> BOOL;

struct CadesSymbols {
    _lib: libloading::Library, // Удерживается в OnceLock до выхода процесса (обход CPCSP-15604!)
    sign_msg: FnSignMsg, sign_hash: FnSignHash, enhance_msg: FnEnhMsg,
    enhance_all: FnEnhAll, verify_detached: FnVerDet, free_blob: FnFreeBlob, free_info: FnFreeInfo,
}

static SYMBOLS: OnceLock<Result<CadesSymbols, String>> = OnceLock::new();

fn api() -> Result<&'static CadesSymbols, String> {
    SYMBOLS.get_or_init(|| {
        let path = if cfg!(windows) { "cades.dll" } else if cfg!(target_os = "macos") { "/opt/cprocsp/lib/libcades.dylib" } else { "/opt/cprocsp/lib/amd64/libcades.so.2" };
        // SAFETY: Библиотека загружается однократно и никогда не выгружается (CPCSP-15604).
        #[allow(unsafe_code)]
        unsafe {
            let lib = libloading::Library::new(path).map_err(|e| format!("dlopen {path}: {e}"))?;
            Ok(CadesSymbols {
                sign_msg: *lib.get(b"CadesSignMessage\0").map_err(|e| e.to_string())?,
                sign_hash: *lib.get(b"CadesSignHash\0").map_err(|e| e.to_string())?,
                enhance_msg: *lib.get(b"CadesEnhanceMessage\0").map_err(|e| e.to_string())?,
                enhance_all: *lib.get(b"CadesEnhanceMessageAll\0").map_err(|e| e.to_string())?,
                verify_detached: *lib.get(b"CadesVerifyDetachedMessage\0").map_err(|e| e.to_string())?,
                free_blob: *lib.get(b"CadesFreeBlob\0").map_err(|e| e.to_string())?,
                free_info: *lib.get(b"CadesFreeVerificationInfo\0").map_err(|e| e.to_string())?,
                _lib: lib,
            })
        }
    }).as_ref().map_err(Clone::clone)
}

struct BlobGuard(*mut CryptDataBlob, FnFreeBlob);
impl Drop for BlobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: указатель выделен libcades и освобождается ровно один раз через CadesFreeBlob.
            #[allow(unsafe_code)] unsafe { (self.1)(self.0); }
        }
    }
}

struct InfoGuard(*mut CadesVerificationInfo, FnFreeInfo);
impl Drop for InfoGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: указатель выделен CadesVerifyDetachedMessage и освобождается через CadesFreeVerificationInfo.
            #[allow(unsafe_code)] unsafe { (self.1)(self.0); }
        }
    }
}

fn encode_wstr(s: &str) -> Vec<WChar> {
    #[cfg(windows)] { s.encode_utf16().chain(std::iter::once(0)).collect() }
    #[cfg(not(windows))] { s.chars().map(|c| c as u32).chain(std::iter::once(0)).collect() }
}

fn make_cades_para(cades_type: DWORD, cert: *const c_void, tsp: Option<&CadesServiceConnectionPara>) -> CadesSignPara {
    CadesSignPara {
        dw_size: size_of::<CadesSignPara>() as DWORD, dw_cades_type: cades_type, p_signer_cert: cert,
        sz_hash_algorithm: OID_GOST_2012_256.as_ptr(), h_additional_store: null_mut(),
        p_tsp_connection_para: tsp.map_or(null(), std::ptr::from_ref), p_proxy_para: null(),
        p_cades_extra_para: null_mut(), c_additional_ocsp: 0, rg_additional_ocsp: null(),
    }
}

pub struct LibCadesFfi;

impl LibCadesFfi {
    pub fn sign_hash_detached(cert_ctx: *const c_void, hash32: &[u8; 32], cades_type: DWORD, tsp_url: Option<&str>) -> Result<Vec<u8>, String> {
        let syms = api()?;
        let wsp = tsp_url.map(encode_wstr);
        let tsp = wsp.as_ref().map(|w| CadesServiceConnectionPara { dw_size: size_of::<CadesServiceConnectionPara>() as DWORD, wsz_uri: w.as_ptr(), p_auth_para: null() });
        let cp = make_cades_para(cades_type, cert_ctx, tsp.as_ref());
        // SAFETY: CryptSignMessagePara — POD-структура C, зануление валидно.
        let mut sp: CryptSignMessagePara = #[allow(unsafe_code)] unsafe { std::mem::zeroed() };
        sp.cb_size = size_of::<CryptSignMessagePara>() as DWORD;
        sp.dw_msg_encoding_type = X509_PK7_ENCODING;
        sp.p_signing_cert = cert_ctx;
        sp.hash_algorithm.psz_obj_id = OID_GOST_2012_256.as_ptr();
        sp.c_msg_cert = 1;
        sp.rgp_msg_cert = &cert_ctx;
        let para = CadesSignMessagePara { dw_size: size_of::<CadesSignMessagePara>() as DWORD, p_sign_message_para: &sp, p_cades_sign_para: &cp };
        let mut out = null_mut();
        // SAFETY: Все указатели валидны на время синхронного вызова; результат охраняется BlobGuard.
        #[allow(unsafe_code)]
        unsafe {
            if (syms.sign_hash)(&para, hash32.as_ptr(), 32, OID_PKCS7_DATA.as_ptr(), &mut out) == 0 { return Err("CadesSignHash failed".into()); }
            let _g = BlobGuard(out, syms.free_blob);
            if out.is_null() { return Err("CadesSignHash returned null".into()); }
            Ok(std::slice::from_raw_parts((*out).pb_data, (*out).cb_data as usize).to_vec())
        }
    }

    pub fn enhance_to_xlt1(cms: &[u8], tsp_url: &str, signer_idx: Option<DWORD>) -> Result<Vec<u8>, String> {
        let syms = api()?;
        let wsp = encode_wstr(tsp_url);
        let tsp = CadesServiceConnectionPara { dw_size: size_of::<CadesServiceConnectionPara>() as DWORD, wsz_uri: wsp.as_ptr(), p_auth_para: null() };
        let cp = make_cades_para(CADES_X_LONG_TYPE_1, null(), Some(&tsp));
        let ep = CadesEnhanceMessagePara { dw_size: size_of::<CadesEnhanceMessagePara>() as DWORD, dw_msg_encoding_type: X509_PK7_ENCODING, p_cades_sign_para: &cp };
        let mut out = null_mut();
        // SAFETY: Входной буфер неизменяем, выходной освобождается BlobGuard.
        #[allow(unsafe_code)]
        unsafe {
            let ok = match signer_idx {
                Some(i) => (syms.enhance_msg)(&ep, i, cms.as_ptr(), cms.len() as DWORD, &mut out),
                None => (syms.enhance_all)(&ep, cms.as_ptr(), cms.len() as DWORD, &mut out),
            };
            if ok == 0 { return Err("CadesEnhanceMessage* failed".into()); }
            let _g = BlobGuard(out, syms.free_blob);
            if out.is_null() { return Err("CadesEnhanceMessage* returned null".into()); }
            Ok(std::slice::from_raw_parts((*out).pb_data, (*out).cb_data as usize).to_vec())
        }
    }

    pub fn verify_detached(cms: &[u8], data: &[u8], signer_idx: DWORD, expected_type: DWORD) -> Result<DWORD, String> {
        let syms = api()?;
        // SAFETY: CryptVerifyMessagePara — POD-структура C.
        let mut vp: CryptVerifyMessagePara = #[allow(unsafe_code)] unsafe { std::mem::zeroed() };
        vp.cb_size = size_of::<CryptVerifyMessagePara>() as DWORD;
        vp.dw_msg_and_cert_encoding_type = X509_PK7_ENCODING;
        let cvp = CadesVerificationPara {
            dw_size: size_of::<CadesVerificationPara>() as DWORD, p_message_content_hash: null(), p_proxy_para: null(),
            h_store: null_mut(), b_reserved2: 0, p_reserved3: null_mut(), dw_cades_type: expected_type, dw_flags: CADES_SKIP_IE_PROXY,
        };
        let para = CadesVerifyMessagePara { dw_size: size_of::<CadesVerifyMessagePara>() as DWORD, p_verify_message_para: &vp, p_cades_verify_para: &cvp };
        let (ptrs, lens, mut info) = ([data.as_ptr()], [data.len() as DWORD], null_mut());
        // SAFETY: Указатели действительны до возврата; info освобождается InfoGuard.
        #[allow(unsafe_code)]
        unsafe {
            let ok = (syms.verify_detached)(&para, signer_idx, cms.as_ptr(), cms.len() as DWORD, 1, ptrs.as_ptr(), lens.as_ptr(), &mut info);
            let _g = InfoGuard(info, syms.free_info);
            if ok == 0 || info.is_null() { return Err("CadesVerifyDetachedMessage failed".into()); }
            let status = (*info).dw_status;
            if status != CADES_VERIFY_SUCCESS { return Err(format!("CAdES verify status={status:#x}")); }
            Ok(status)
        }
    }
}
```

### 2.2. ФСБ-гейт СКЗИ (`provider_cryptopro.rs`) и таблица сертификатов/лицензий
```rust
// crates/aifina-rs/crates/aifina-crypto-gost/src/provider_cryptopro.rs
use aifina_core::{BusinessDate, Failure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkziProduct {
    CryptoProCsp40,
    CryptoProCsp50R3 { build: u32, ks_class: u8 }, // 5.0.12000/13000 (до 01.05.2027), 5.0.13003 (до 06.11.2028), R3 изв.2 (до 25.11.2028)
    VipNetCsp448,                                  // СФ/124-4702: Hard Block с 2026-12-28!
    VipNetCsp5Win,
    VipNetOsslLinux,                               // Сертификат ФСБ от 15.04.2026
    VipNetPkiClient,                               // СФ/114-5571 до 31.03.2027
    RutokenEcp30,                                  // СФ/124-5445 до 01.05.2027
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsbGateVerdict {
    Allowed,
    AllowedWithExpiryWarning { days_left: i64, expires_on: BusinessDate },
}

pub fn evaluate_fsb_skzi_gate(product: &SkziProduct, today: BusinessDate) -> Result<FsbGateVerdict, Failure> {
    let vipnet_cutoff = BusinessDate::from_ymd(2026, 12, 28)?;
    let csp5_early_cutoff = BusinessDate::from_ymd(2027, 5, 1)?;
    let csp5_r33_cutoff = BusinessDate::from_ymd(2028, 11, 6)?;
    let vipnet_pki_cutoff = BusinessDate::from_ymd(2027, 3, 31)?;

    let expires_on = match product {
        SkziProduct::CryptoProCsp40 => {
            return Err(Failure::unprocessable(
                "aifina.crypto.expired_skzi",
                "КриптоПро CSP 4.0 заблокирован: сертификат ФСБ истёк 15.01.2026.",
                Some("Обновите СКЗИ до КриптоПро CSP 5.0 R3.3 (5.0.13003) или R3 изв.2."),
            ));
        }
        SkziProduct::VipNetCsp448 => vipnet_cutoff,
        SkziProduct::CryptoProCsp50R3 { build, .. } if *build >= 13003 => csp5_r33_cutoff,
        SkziProduct::CryptoProCsp50R3 { .. } => csp5_early_cutoff,
        SkziProduct::VipNetPkiClient => vipnet_pki_cutoff,
        SkziProduct::RutokenEcp30 => csp5_early_cutoff,
        SkziProduct::VipNetCsp5Win | SkziProduct::VipNetOsslLinux => return Ok(FsbGateVerdict::Allowed),
    };

    if today >= expires_on {
        return Err(Failure::unprocessable(
            "aifina.crypto.expired_skzi",
            &format!("СКЗИ {product:?} заблокировано: срок сертификата ФСБ истёк {expires_on}."),
            Some("Перейдите на сертифицированную линейку КриптоПро CSP 5.0 R3.3 / ViPNet CSP 5 / ViPNet OSSL."),
        ));
    }
    let days_left = today.days_until(expires_on);
    if days_left <= 30 {
        Ok(FsbGateVerdict::AllowedWithExpiryWarning { days_left, expires_on })
    } else {
        Ok(FsbGateVerdict::Allowed)
    }
}
```

### 2.3. Тонкий Browser Plug-in адаптер `apps/aifina-web/src/crypto/ukepSignerClient.ts` (`strict: true`, `0 any`)
```typescript
// apps/aifina-web/src/crypto/ukepSignerClient.ts
// Vendored /vendor/cadesplugin_api.js >= 2.4.2 с SRI sha384-... (0 внешних CDN!)
const EXT_SCRIPT_RE =
  /^(?:chrome-extension:\/\/(?:pfhgbfnnjiafkhfdkmpiflachepdcjod|iifchhfnnmpdbibifmljnfjhpififfog|epebfcehmdedogndhlcacafjaacknbcm)|moz-extension:\/\/[0-9a-f-]+)\/nmcades_plugin_api\.js$/;

const CADESCOM_CADES_BES = 1;
const CADESCOM_HASH_ALGORITHM_CP_GOST_3411_2012_256 = 101;

interface CadesPluginGlobal {
  then<T>(onFulfilled: () => T | PromiseLike<T>, onRejected?: (err: unknown) => unknown): Promise<T>;
  CreateObjectAsync<T>(progId: string): Promise<T>;
}

interface CadesHashedData {
  propset_Algorithm(alg: number): Promise<void>;
  SetHashValue(hexDigest: string): Promise<void>;
}

interface CadesSignedData {
  SignHash(hashedData: CadesHashedData, signer: unknown, cadesType: number): Promise<string>;
}

declare global {
  interface Window {
    cadesplugin?: CadesPluginGlobal;
    trustedTypes?: {
      defaultPolicy?: unknown;
      createPolicy(name: string, rules: { createScriptURL(input: string): string }): unknown;
    };
  }
}

let pluginPromise: Promise<CadesPluginGlobal> | null = null;

export function initCadesPlugin(nonce: string, expectedSriSha384: string): Promise<CadesPluginGlobal> {
  if (pluginPromise !== null) return pluginPromise;
  pluginPromise = new Promise<CadesPluginGlobal>((resolve, reject) => {
    if (window.trustedTypes && !window.trustedTypes.defaultPolicy) {
      window.trustedTypes.createPolicy("default", {
        createScriptURL: (u: string): string => {
          if (u === "/vendor/cadesplugin_api.js" || EXT_SCRIPT_RE.test(u)) return u;
          throw new TypeError(`Blocked untrusted script URL: ${u}`);
        },
      });
    }
    const el = document.createElement("script");
    el.nonce = nonce;
    el.async = true;
    el.integrity = expectedSriSha384;
    el.crossOrigin = "anonymous";
    el.src = "/vendor/cadesplugin_api.js";
    el.onload = () => {
      const api = window.cadesplugin;
      if (!api) {
        pluginPromise = null;
        reject(new Error("cadesplugin_missing_after_load"));
        return;
      }
      api.then(() => resolve(api), (err) => { pluginPromise = null; reject(err); });
    };
    el.onerror = () => { pluginPromise = null; reject(new Error("cadesplugin_load_error")); };
    document.head.appendChild(el);
  });
  return pluginPromise;
}

export async function signStreebog256DetachedBes(
  api: CadesPluginGlobal,
  signer: unknown,
  streebog256Hex: string,
): Promise<string> {
  const hashed = await api.CreateObjectAsync<CadesHashedData>("CAdESCOM.HashedData");
  await hashed.propset_Algorithm(CADESCOM_HASH_ALGORITHM_CP_GOST_3411_2012_256);
  await hashed.SetHashValue(streebog256Hex.toUpperCase());
  const signedData = await api.CreateObjectAsync<CadesSignedData>("CAdESCOM.CadesSignedData");
  return signedData.SignHash(hashed, signer, CADESCOM_CADES_BES);
}
```

### 2.4. 7-шаговый валидатор МЧД `003` (`packs/ru/connector/src/mchd_003_validator.rs <= 250 LOC`)
```rust
// packs/ru/connector/src/mchd_003_validator.rs (строго <= 250 LOC, #![forbid(unsafe_code)])
use std::collections::HashSet;
use aifina_core::{Failure, Money};
use aifina_ports::crypto::{CmsSignature, CryptoProvider};
use aifina_ports::xsd::XsdValidator;

pub const MAX_DELEGATION_DEPTH: u8 = 8;
pub const EDO_BACKGROUND_CPRR_MAX_TTL_SECS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MchdVerificationPurpose {
    TaxDeclarationOrSigningLive, // Строго TTL = 0 s (живой запрос в ЦПРР!)
    EdoBackgroundPoll,           // Макс. TTL <= 300 s (учёт авто-отзыва ЕГРЮЛ 2026)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CprrStatus { Active, RevocationPending, Revoked, NotFound }

#[derive(Debug, Clone)]
pub struct CprrLookupResult {
    pub status: CprrStatus,
    pub revoked_effective_at_ms: Option<i64>,
    pub cprr_evidence_ref: String,
    pub checked_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct ParsedMchd003 {
    pub guid: String,                  // /Доверенность/Документ/Довер/СвДов/@НомДовер
    pub issuer_inn: String,            // .../СвРосОрг/@ИННЮЛ
    pub rep_inn: String,               // .../СведФизЛ/@ИННФЛ (Приказ № 1001)
    pub rep_snils: String,             // .../СведФизЛ/@СНИЛС (Приказ № 1001)
    pub rep_birth_date_present: bool,  // .../СведФЛ/@ДатаРожд (Приказ № 1001)
    pub rep_fio_present: bool,         // .../СведФЛ/ФИО (хранится только в pii_vault_subject!)
    pub valid_from_ms: i64,            // @ДатаВыдДовер
    pub valid_to_ms: i64,              // @СрокДейст (включительно до 23:59:59)
    pub allow_subdelegation: bool,     // @ПрПередов in {2, 3}
    pub parent_mchd_guid: Option<String>,
    pub has_notary_block: bool,        // <СвНотУд> при передоверии ст. 187 ГК РФ
    pub is_machine_readable: bool,     // @ТипПолн == "1"
    pub powers: Vec<(String, String)>, // Пары (КодПолн, Наименование) по ЕСНСИ
    pub max_deal_amount: Option<Money>,
}

pub trait MchdExternalPort: Send + Sync {
    /// 3-польный запрос в ЦПРР ФНС: поиск только по GUID ЗАПРЕЩЁН!
    fn lookup_cprr_3tuple(&self, guid: &str, issuer_inn: &str, rep_inn: &str, max_ttl_secs: i64) -> Result<CprrLookupResult, Failure>;
    fn fetch_parent_mchd(&self, guid: &str) -> Result<(Vec<u8>, CmsSignature), Failure>;
    /// Сверка пары (КодПолн, Наименование) со снимком ЕСНСИ (6976/8121/9895/11529, Приказ № 1001).
    fn esnsi_pair_matches(&self, code: &str, exact_name: &str) -> bool;
}

pub struct Mchd003Validator<'a> {
    pub xsd: &'a dyn XsdValidator,
    pub crypto: &'a dyn CryptoProvider,
    pub ext: &'a dyn MchdExternalPort,
}

impl<'a> Mchd003Validator<'a> {
    pub fn validate_7_steps(
        &self,
        mchd_xml: &[u8],
        mchd_sig: &CmsSignature,
        signer_cert_inn: &str,
        signer_cert_snils: &str,
        required_power_code: &str,
        deal_gross: Money,
        t_precheck_ms: i64,
        t_sig_ms: i64,
        purpose: MchdVerificationPurpose,
    ) -> Result<CprrLookupResult, Failure> {
        let mut visited = HashSet::new();
        self.validate_node(
            mchd_xml, mchd_sig, signer_cert_inn, signer_cert_snils,
            required_power_code, deal_gross, t_precheck_ms, t_sig_ms, purpose, 0, &mut visited,
        )
    }

    fn validate_node(
        &self,
        mchd_xml: &[u8],
        mchd_sig: &CmsSignature,
        expected_rep_inn: &str,
        expected_rep_snils: &str,
        required_power_code: &str,
        deal_gross: Money,
        t_precheck_ms: i64,
        t_sig_ms: i64,
        purpose: MchdVerificationPurpose,
        depth: u8,
        visited: &mut HashSet<String>,
    ) -> Result<CprrLookupResult, Failure> {
        if depth > MAX_DELEGATION_DEPTH {
            return Err(Failure::forbidden("aifina.mchd.delegation_chain_broken", "Глубина передоверия > 8", None));
        }
        // Шаг 1: XSD EMCHD_1 в aifina-parser-sandbox (libxml2 2.15.4)
        let xsd_rep = self.xsd.validate(mchd_xml, "ON_EMCHD_003")?;
        if !xsd_rep.valid {
            return Err(Failure::unprocessable("aifina.mchd.schema_invalid", "МЧД не прошла XSD EMCHD_1", None));
        }
        let parsed = parse_emchd_003_quick_xml(mchd_xml)?;
        if !visited.insert(parsed.guid.clone()) {
            return Err(Failure::forbidden("aifina.mchd.delegation_chain_broken", "Цикл в цепочке передоверия", None));
        }
        // Шаг 2: Обязательные реквизиты Приказа № 1001 + точное совпадение (код, наименование) ЕСНСИ
        if !parsed.rep_fio_present || !parsed.rep_birth_date_present || parsed.rep_snils.is_empty() || parsed.rep_inn.is_empty() {
            return Err(Failure::unprocessable("aifina.mchd.order_1001_fields_missing", "Отсутствуют обязательные поля Приказа № 1001", None));
        }
        if !parsed.is_machine_readable {
            return Err(Failure::conflict("aifina.mchd.text_authority_manual_review", "Текстовые полномочия запрещены для автопроведения", None));
        }
        let has_power = parsed.powers.iter().any(|(c, name)| {
            c == required_power_code && self.ext.esnsi_pair_matches(c, name)
        });
        if !has_power {
            return Err(Failure::forbidden("aifina.mchd.authority_insufficient", "Код/наименование полномочия не совпадает с ЕСНСИ", None));
        }
        if let Some(cap) = parsed.max_deal_amount {
            if deal_gross.minor > cap.minor {
                return Err(Failure::unprocessable("aifina.mchd.deal_limit_exceeded", "Сумма сделки превышает лимит МЧД", None));
            }
        }
        // Шаг 3: Верификация УКЭП доверителя (ЕИО или нотариуса) в CryptoProvider
        let sig_rep = self.crypto.verify_detached(mchd_xml, mchd_sig)?;
        if !sig_rep.valid {
            return Err(Failure::unprocessable("aifina.mchd.principal_sig_invalid", "УКЭП доверителя на МЧД недействительна", None));
        }
        // Шаг 4 & 5: 3-польный запрос ЦПРР + политика TTL (0s для ФНС/подписания, <=300s фон) + fail-closed 503
        let ttl = match purpose {
            MchdVerificationPurpose::TaxDeclarationOrSigningLive => 0,
            MchdVerificationPurpose::EdoBackgroundPoll => EDO_BACKGROUND_CPRR_MAX_TTL_SECS,
        };
        let cprr = self.ext.lookup_cprr_3tuple(&parsed.guid, &parsed.issuer_inn, &parsed.rep_inn, ttl)?;
        if cprr.status == CprrStatus::NotFound || cprr.status == CprrStatus::RevocationPending {
            return Err(Failure::unprocessable("aifina.mchd.revoked_or_egrul_terminated", "МЧД не найдена или в процессе отзыва ЦПРР", None));
        }
        // Шаг 6: Проверка цепочки передоверия (<СвПередов>)
        if let Some(parent_guid) = &parsed.parent_mchd_guid {
            let (parent_xml, parent_sig) = self.ext.fetch_parent_mchd(parent_guid)?;
            let parent_parsed = parse_emchd_003_quick_xml(&parent_xml)?;
            if !parent_parsed.allow_subdelegation || parsed.valid_to_ms > parent_parsed.valid_to_ms {
                return Err(Failure::forbidden("aifina.mchd.delegation_chain_broken", "Нарушены права/сроки передоверия родительской МЧД", None));
            }
            self.validate_node(
                &parent_xml, &parent_sig, &parent_parsed.rep_inn, &parent_parsed.rep_snils,
                required_power_code, deal_gross, t_precheck_ms, t_sig_ms, purpose, depth + 1, visited,
            )?;
        }
        // Шаг 7: Связывание субъекта подписи (ИННФЛ + СНИЛС) и интервальный предикат [t_precheck, T_sig]
        if parsed.rep_inn != expected_rep_inn || parsed.rep_snils != expected_rep_snils {
            return Err(Failure::forbidden("aifina.mchd.signer_mismatch", "ИННФЛ/СНИЛС сертификата не совпадает с представителем МЧД", None));
        }
        let in_window = parsed.valid_from_ms <= t_precheck_ms && t_sig_ms <= parsed.valid_to_ms;
        let revoked_before_or_at_sig = cprr.revoked_effective_at_ms.is_some_and(|r| r <= t_sig_ms);
        if !in_window || revoked_before_or_at_sig {
            return Err(Failure::unprocessable("aifina.mchd.expired_or_revoked_at_signing_time", "МЧД не действовала на момент [t_precheck, T_sig]", None));
        }
        Ok(cprr)
    }
}
```
*Примечание:* `parse_emchd_003_quick_xml` реализована на `quick-xml >= 0.41.0` (~45 LOC), итоговый размер файла `<= 250 LOC`.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Сводная матрица сертификатов ФСБ и прайс лицензий КриптоПро CSP 5.0 (на 06.12.2026)
| Продукт / Компонент | Сертификат ФСБ / Тип лицензии | Срок действия / Цена (без НДС) | Инженерное правило |
|---|---|---|---|
| **КриптоПро CSP 4.0** | — | Истёк **15.01.2026** | **HARD BLOCK (`422 expired-skzi`)** |
| **ViPNet CSP 4.4.8 (исп. 1–6)** | `СФ/124-4702` (КС1–КС3) | Истекает **28.12.2026** (без продления) | Warning за 30 дн. → **HARD BLOCK с `2026-12-28`** |
| **КриптоПро CSP 5.0 R3.3** (`5.0.13003`, КС1 Base) | `СФ/114-5302` | **до 06.11.2028** | Базовый стандарт АРМ и контейнеров КС1 |
| **КриптоПро CSP 5.0 R3 изв.2** (`5.0.13000+`, КС1–КС3) | `СФ/114-5310`, `СФ/124-5311/5312` | **до 25.11.2028** | Основной серверный стандарт Linux/Windows КС1–КС3 |
| **КриптоПро CSP 5.0 R3 ранний** (`5.0.12000/13000`) | `СФ/124-4918/4921` | до **01.05.2027** | Плановое обновление до R3 изв.2 / R3.3 в Q1 2027 |
| **ViPNet PKI Client / Client 4.5 / OSSL / CSP 5** | `СФ/114-5571` (`31.03.2027`), `СФ/124-5189` (`20.06.2028`), OSSL (`15.04.2026`) | Актуальны | Замена ViPNet 4.4: Windows → CSP 5, Linux → ViPNet OSSL / PKI Client |
| **Лицензии КриптоПро 5.0 (прямой прайс / партнёры)** | РМ: `1 850 ₽`/год или `3 700 ₽` бессрочно; Сервер КС1/КС2: `70 000 ₽` (без TLS-сервера в Linux); Сервер КС3: `130 000 ₽`; **TSP/OCSP Client 2.0**: `4 500 ₽` (партнёры от `1 800 ₽`); DVD+формуляр: `1 670 ₽` | Базовые лицензии TSP/OCSP Client 2.0 легально работают на сервере | Вынесение `BES -> XLT1` на сервер полностью исключает покупку клиентских лицензий TSP/OCSP на АРМ! |

### 3.2. SQL-инвариант кэша МЧД (`0063_doc_ukep_mchd_schema.sql`) и платформенные детали
```sql
-- Идентично в PG 19 (+ Paired FORCE RLS) и SQLite 3.54+ STRICT:
CHECK (
  NOT cache_reusable_forever
  OR (cprr_status = 'REVOKED' AND revoked_effective_at_ms IS NOT NULL)
)
```
- **ПДн (`L16`):** `doc_ukep_signature` и `doc_mchd_cache` содержат только `signer_pii_subject_id` / `representative_pii_id` (FK `pii_vault_subject`), `0` колонок `signer_fio`, `representative_fio`, `snils_raw`, `passport_number`.
- **Токены и Mobile/Desktop:** `cryptoki >= 0.12.1` (RUSTSEC-2026-0286) в выделенном OS-потоке-акторе (`CKM_GOSTR3410 = 0x00001201`), PIN-буфер строго `Zeroizing<Vec<u8>>`; macOS — дочерний `aifina-pkcs11-helper` по Unix-сокету (сохраняет Library Validation); iOS — `RtPcsc >= 5.5.0` SCard API + pre-hash ГОСТ Р 34.11-2012 до старта 20 s CoreNFC; Android — `rtpcsc >= 2.5.0` (16 КБ ELF).
- **CI без СКЗИ:** `OpenSSL 3.5 LTS` + `gost-provider v3.0.5` (статическая линковка, RFC 9337/9548) + обязательный живой cross-test на раннере с `CryptCP 5.0` (`>= 5.0.13600`).

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_fsb_skzi_gate_blocks_csp40_and_vipnet448_from_2026_12_28` | `aifina-crypto-gost` | CSP 4.0 -> `422 expired-skzi`; ViPNet 4.4.8 на `2026-12-10` -> Warning (18 d), на `2026-12-28` -> `422 expired-skzi`; CSP 5.0.13003 -> Allowed |
| `test_cryptcp_50_live_xlt1_and_cades_a_crosstest` | `aifina-crypto-gost` | Откреплённая `CAdES-BES -> XLT1` (`.21..25`) и `CAdES-A` над `windows-1251` XML проходит `cryptcp -verify -detached` (`ErrorCode: 0x00000000`) и `cms_inspector` |
| `test_cades_enhancement_no_silent_downgrade_on_ocsp_failure` | `aifina-crypto-gost` | Обрыв OCSP/TSP или отсутствие `.25` -> `aifina.crypto.cades_enhancement_incomplete`, `0` сохранения `CAdES-T` |
| `test_mchd_003_zero_ttl_revoked_15min_before_deal` | `aifina-pack-ru-connector` | В `10:00` ACTIVE, в `10:05` отозвана в ЦПРР, в `10:15` УПД -> живой 3-польный запрос ЦПРР, статус `IN_HOLD_MCHD_2007`, УС `2007`, `0` проводок |
| `test_mchd_003_cprr_503_fail_closed_no_false_us2007` | `aifina-pack-ru-connector` | `HTTP 503` от ЦПРР -> `IN_PENDING_CPRR_RETRY` (`503`), `0` ложных УС `2007` |
| `test_mchd_003_order_1001_esnsi_name_mismatch_and_chain_depth_9` | `aifina-pack-ru-connector` | Несовпадение наименования полномочия с ЕСНСИ, отсутствие `ДатаРожд`, глубина передоверия `> 8` или превышение лимита на `1` коп. -> отказ |
| `test_mchd_003_shadow_uppsala_lenient_anyuri` | `aifina-xml-xsd` | `EMCHD_1` 003 проходит `libxml2` и `uppsala =0.12.1` (`set_lenient(true)`) с `0` расхождений |

```bash
# Команды верификации P6.3
MANIFEST="crates/aifina-rs/Cargo.toml"
test "$(wc -l < crates/aifina-rs/crates/aifina-crypto-gost/src/libcades_ffi.rs)" -le 200
test "$(wc -l < packs/ru/connector/src/mchd_003_validator.rs)" -le 250
cargo test --manifest-path "$MANIFEST" -p aifina-crypto-gost cryptcp_cades_crosstest
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-connector mchd_003
(cd apps/aifina-web && npx tsc --noEmit)
```
