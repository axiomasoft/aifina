use super::*;

#[cfg(unix)]
#[test]
fn skzi_crypto_provider_executes_sign_verify_and_enhance_with_loaded_libcades() -> Result<(), String>
{
    let dir = std::env::temp_dir().join(format!("aifina-mock-cades-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let c_src = dir.join("mock_libcades.c");
    let so_path = dir.join("libmock_cades.so");

    // Strict ABI-compliant mock libcades + libcapi20 exporting the exact Material #25 §2.1
    // `cades.h`/`wincrypt.h` structs (`CADES_SIGN_MESSAGE_PARA`, `CRYPT_SIGN_MESSAGE_PARA`,
    // `CADES_SIGN_PARA`, `CADES_VERIFY_MESSAGE_PARA`, `CADES_ENHANCE_MESSAGE_PARA`, and CAPI20
    // `Cert*` store/lookup/free functions) with a valid DER SignedData carrying Streebog-256.
    let mock_c = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef uint32_t WCHAR_UNIX;

typedef struct {
    unsigned int cbData;
    unsigned char *pbData;
} CRYPT_DATA_BLOB;

typedef struct {
    const char *pszObjId;
    CRYPT_DATA_BLOB Parameters;
} CRYPT_ALGORITHM_IDENTIFIER;

typedef struct {
    unsigned int cbSize;
    unsigned int dwMsgEncodingType;
    const void *pSigningCert;
    CRYPT_ALGORITHM_IDENTIFIER HashAlgorithm;
    const void *pvHashAuxInfo;
    unsigned int cMsgCert;
    const void * const *rgpMsgCert;
    unsigned int cMsgCrl;
    const void * const *rgpMsgCrl;
    unsigned int cAuthAttr;
    const void *rgAuthAttr;
    unsigned int cUnauthAttr;
    const void *rgUnauthAttr;
    unsigned int dwFlags;
    unsigned int dwInnerContentType;
} CRYPT_SIGN_MESSAGE_PARA;

typedef struct {
    unsigned int cbSize;
    unsigned int dwMsgAndCertEncodingType;
    uintptr_t hCryptProv;
    const void *pfnGetSignerCertificate;
    const void *pvGetArg;
} CRYPT_VERIFY_MESSAGE_PARA;

typedef struct {
    unsigned int dwSize;
    const WCHAR_UNIX *wszUri;
    const void *pAuthPara;
} CADES_SERVICE_CONNECTION_PARA;

typedef struct {
    unsigned int dwSize;
    unsigned int dwCadesType;
    const void *pSignerCert;
    const char *szHashAlgorithm;
    void *hAdditionalStore;
    const CADES_SERVICE_CONNECTION_PARA *pTspConnectionPara;
    const void *pProxyPara;
    void *pCadesExtraPara;
    unsigned int cAdditionalOCSP;
    const WCHAR_UNIX * const *rgAdditionalOCSP;
} CADES_SIGN_PARA;

typedef struct {
    unsigned int dwSize;
    const CRYPT_SIGN_MESSAGE_PARA *pSignMessagePara;
    const CADES_SIGN_PARA *pCadesSignPara;
} CADES_SIGN_MESSAGE_PARA;

typedef struct {
    unsigned int dwSize;
    unsigned int dwMsgEncodingType;
    const CADES_SIGN_PARA *pCadesSignPara;
} CADES_ENHANCE_MESSAGE_PARA;

typedef struct {
    unsigned int dwSize;
    const void *pMessageContentHash;
    const void *pProxyPara;
    void *hStore;
    int bReserved2;
    void *pReserved3;
    unsigned int dwCadesType;
    unsigned int dwFlags;
} CADES_VERIFICATION_PARA;

typedef struct {
    unsigned int dwSize;
    const CRYPT_VERIFY_MESSAGE_PARA *pVerifyMessagePara;
    const CADES_VERIFICATION_PARA *pCadesVerifyPara;
} CADES_VERIFY_MESSAGE_PARA;

typedef struct {
    unsigned int dwLowDateTime;
    unsigned int dwHighDateTime;
} FILETIME_MOCK;

typedef struct {
    unsigned int dwSize;
    unsigned int dwStatus;
    const void *pSignerCert;
    const FILETIME_MOCK *pSigningTime;
    const FILETIME_MOCK *pReserved;
    const FILETIME_MOCK *pSigTsTime;
} CADES_VERIFICATION_INFO;

typedef struct {
    uint32_t magic;
    unsigned char thumb[20];
} MOCK_CERT_CONTEXT;

static const uint32_t MOCK_CERT_MAGIC = 0x43455254u;
static const unsigned char EXPECTED_THUMB[20] = {
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a,
    0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14
};
static int STORE_SENTINEL = 1;

static const unsigned char VALID_CMS_DER[] = {
    0x30, 0x2F,
    0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02,
    0xA0, 0x22,
    0x30, 0x20,
    0x02, 0x01, 0x01,
    0x31, 0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x85, 0x03, 0x07, 0x01, 0x01, 0x02, 0x02,
    0x30, 0x0B, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01,
    0x31, 0x00
};

static CRYPT_DATA_BLOB *alloc_cms_blob(void) {
    CRYPT_DATA_BLOB *b = (CRYPT_DATA_BLOB *)malloc(sizeof(CRYPT_DATA_BLOB));
    if (!b) return NULL;
    b->cbData = (unsigned int)sizeof(VALID_CMS_DER);
    b->pbData = (unsigned char *)malloc(sizeof(VALID_CMS_DER));
    if (!b->pbData) { free(b); return NULL; }
    memcpy(b->pbData, VALID_CMS_DER, sizeof(VALID_CMS_DER));
    return b;
}

void *CertOpenSystemStoreA(uintptr_t hProv, const char *szSubsystemProtocol) {
    (void)hProv;
    if (!szSubsystemProtocol || strcmp(szSubsystemProtocol, "MY") != 0) return NULL;
    return &STORE_SENTINEL;
}

const void *CertFindCertificateInStore(void *hCertStore, unsigned int dwCertEncodingType,
                                       unsigned int dwFindFlags, unsigned int dwFindType,
                                       const void *pvFindPara, const void *pPrevCertContext) {
    (void)dwFindFlags;
    (void)pPrevCertContext;
    if (hCertStore != &STORE_SENTINEL) return NULL;
    if (dwCertEncodingType != 0x00010001u || dwFindType != 0x00010000u || !pvFindPara) return NULL;
    const CRYPT_DATA_BLOB *hb = (const CRYPT_DATA_BLOB *)pvFindPara;
    if (hb->cbData != 20 || !hb->pbData) return NULL;
    if (memcmp(hb->pbData, EXPECTED_THUMB, 20) != 0) return NULL;
    MOCK_CERT_CONTEXT *ctx = (MOCK_CERT_CONTEXT *)malloc(sizeof(MOCK_CERT_CONTEXT));
    if (!ctx) return NULL;
    ctx->magic = MOCK_CERT_MAGIC;
    memcpy(ctx->thumb, hb->pbData, 20);
    return ctx;
}

int CertFreeCertificateContext(const void *pCertContext) {
    free((void *)pCertContext);
    return 1;
}

int CertCloseStore(void *hCertStore, unsigned int dwFlags) {
    (void)dwFlags;
    return (hCertStore == &STORE_SENTINEL) ? 1 : 0;
}

int CadesFreeBlob(CRYPT_DATA_BLOB *pBlob) {
    if (pBlob) {
        free(pBlob->pbData);
        free(pBlob);
    }
    return 1;
}

int CadesFreeVerificationInfo(void *pInfo) {
    free(pInfo);
    return 1;
}

int CadesSignHash(const CADES_SIGN_MESSAGE_PARA *pPara, const unsigned char *pbHash,
                  unsigned int cbHash, const char *pszInnerContentObjID, CRYPT_DATA_BLOB **ppOut) {
    if (!pPara || !pbHash || cbHash != 32 || !pszInnerContentObjID || !ppOut) return 0;
    if (pPara->dwSize != sizeof(CADES_SIGN_MESSAGE_PARA)) return 0;
    if (strcmp(pszInnerContentObjID, "1.2.840.113549.1.7.1") != 0) return 0;

    const CRYPT_SIGN_MESSAGE_PARA *sp = pPara->pSignMessagePara;
    const CADES_SIGN_PARA *cp = pPara->pCadesSignPara;
    if (!sp || !cp) return 0;
    if (sp->cbSize != sizeof(CRYPT_SIGN_MESSAGE_PARA)) return 0;
    if (sp->dwMsgEncodingType != 0x00010001u) return 0;
    if (!sp->pSigningCert || sp->cMsgCert != 1 || !sp->rgpMsgCert || sp->rgpMsgCert[0] != sp->pSigningCert) return 0;
    if (!sp->HashAlgorithm.pszObjId || strcmp(sp->HashAlgorithm.pszObjId, "1.2.643.7.1.1.2.2") != 0) return 0;

    if (cp->dwSize != sizeof(CADES_SIGN_PARA)) return 0;
    if (cp->dwCadesType != 0x5du) return 0;
    if (cp->pSignerCert != sp->pSigningCert) return 0;
    if (!cp->szHashAlgorithm || strcmp(cp->szHashAlgorithm, "1.2.643.7.1.1.2.2") != 0) return 0;
    if (!cp->pTspConnectionPara || cp->pTspConnectionPara->dwSize != sizeof(CADES_SERVICE_CONNECTION_PARA)) return 0;
    if (!cp->pTspConnectionPara->wszUri || cp->pTspConnectionPara->wszUri[0] != (WCHAR_UNIX)'h') return 0;

    const MOCK_CERT_CONTEXT *cert = (const MOCK_CERT_CONTEXT *)sp->pSigningCert;
    if (cert->magic != MOCK_CERT_MAGIC || memcmp(cert->thumb, EXPECTED_THUMB, 20) != 0) return 0;

    *ppOut = alloc_cms_blob();
    return (*ppOut != NULL) ? 1 : 0;
}

int CadesVerifyDetachedMessage(const CADES_VERIFY_MESSAGE_PARA *pPara, unsigned int dwIdx,
                               const unsigned char *pbSig, unsigned int cbSig,
                               unsigned int cToBeSigned,
                               const unsigned char **rgpbToBeSigned,
                               const unsigned int *rgcbToBeSigned,
                               CADES_VERIFICATION_INFO **ppInfo) {
    (void)dwIdx;
    if (!pPara || pPara->dwSize != sizeof(CADES_VERIFY_MESSAGE_PARA)) return 0;
    if (!pPara->pVerifyMessagePara || pPara->pVerifyMessagePara->cbSize != sizeof(CRYPT_VERIFY_MESSAGE_PARA)) return 0;
    if (pPara->pVerifyMessagePara->dwMsgAndCertEncodingType != 0x00010001u) return 0;
    if (!pPara->pCadesVerifyPara || pPara->pCadesVerifyPara->dwSize != sizeof(CADES_VERIFICATION_PARA)) return 0;
    if (!pbSig || cbSig == 0 || cToBeSigned != 1 || !rgpbToBeSigned || !rgcbToBeSigned || !ppInfo) {
        return 0;
    }
    CADES_VERIFICATION_INFO *info = (CADES_VERIFICATION_INFO *)calloc(1, sizeof(CADES_VERIFICATION_INFO));
    if (!info) return 0;
    info->dwSize = (unsigned int)sizeof(CADES_VERIFICATION_INFO);
    if (rgcbToBeSigned[0] == 13 && memcmp(rgpbToBeSigned[0], "valid-payload", 13) == 0) {
        info->dwStatus = 0;
    } else {
        info->dwStatus = 0x80091007u;
    }
    *ppInfo = info;
    return 1;
}

int CadesEnhanceMessage(const CADES_ENHANCE_MESSAGE_PARA *pPara, unsigned int dwIdx,
                        const unsigned char *pbSig, unsigned int cbSig,
                        CRYPT_DATA_BLOB **ppOut) {
    (void)dwIdx;
    if (!pPara || pPara->dwSize != sizeof(CADES_ENHANCE_MESSAGE_PARA)) return 0;
    if (pPara->dwMsgEncodingType != 0x00010001u) return 0;
    if (!pPara->pCadesSignPara || pPara->pCadesSignPara->dwSize != sizeof(CADES_SIGN_PARA)) return 0;
    if (pPara->pCadesSignPara->dwCadesType != 0xddu) return 0;
    if (!pbSig || cbSig == 0 || !ppOut) return 0;
    *ppOut = alloc_cms_blob();
    return (*ppOut != NULL) ? 1 : 0;
}
"#;
    std::fs::write(&c_src, mock_c).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-O2", "-o"])
        .arg(&so_path)
        .arg(&c_src)
        .status()
        .map_err(|e| format!("failed to invoke cc: {e}"))?;
    assert!(status.success(), "failed to compile mock libcades.so");

    let today = BusinessDate::parse("2026-04-15").map_err(|e| e.to_string())?;
    let mut provider = SkziCryptoProvider::new(
        SkziIdentity {
            product: "CryptoPro CSP".to_owned(),
            version: "5.0.13003".to_owned(),
        },
        today,
        1_775_000_100,
    );
    provider.libcades_path = so_path.display().to_string();
    provider.tsa_url = Some("http://tsp.example.invalid/tsp/tsp.srf".to_owned());

    let proof = HumanActorProof {
        actor_user_id: ActorId::parse("usr_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        session_id: SessionId::parse("ses_01J00000000000000000000001")
            .map_err(|e| e.to_string())?,
        proof_token: "webauthn.ok".to_owned(),
        issued_at_epoch_seconds: 1_775_000_080,
        max_age_seconds: 300,
    };

    // 1. sign_detached resolves non-null signer cert for requested SHA-1 thumbprint and invokes
    //    `CadesSignHash` with strict `CadesSignMessagePara` ABI!
    let sig = provider
        .sign_detached(
            SignRequest {
                doc_id: PrefixedUlid::parse("doc_01J00000000000000000000001")
                    .map_err(|e| e.to_string())?,
                payload_digest_streebog256: streebog_256(b"valid-payload"),
                cert_thumbprint_sha1: "0102030405060708090a0b0c0d0e0f1011121314".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &proof,
        )
        .map_err(|e| e.detail)?;
    assert!(sig.detached);
    assert_eq!(sig.level, CadesLevel::CadesXLongType1);
    let meta = provider.inspect_cms_metadata(&sig).map_err(|e| e.detail)?;
    assert_eq!(meta.digest_oid, "1.2.643.7.1.1.2.2");

    // 1b. Unknown SHA-1 thumbprint MUST fail (never sign with a null signer certificate)!
    let missing_cert_err = provider
        .sign_detached(
            SignRequest {
                doc_id: PrefixedUlid::parse("doc_01J00000000000000000000002")
                    .map_err(|e| e.to_string())?,
                payload_digest_streebog256: streebog_256(b"valid-payload"),
                cert_thumbprint_sha1: "ffffffffffffffffffffffffffffffffffffffff".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &proof,
        )
        .err()
        .ok_or_else(|| "unknown certificate thumbprint must fail closed".to_owned())?;
    assert_eq!(missing_cert_err.status, 503);

    // 1c. Malformed non-20-byte thumbprint MUST be rejected with 400 validation error!
    let bad_thumb_err = provider
        .sign_detached(
            SignRequest {
                doc_id: PrefixedUlid::parse("doc_01J00000000000000000000003")
                    .map_err(|e| e.to_string())?,
                payload_digest_streebog256: streebog_256(b"valid-payload"),
                cert_thumbprint_sha1: "aabbcc".to_owned(),
                target_level: CadesLevel::CadesXLongType1,
                tsa_url: None,
            },
            &proof,
        )
        .err()
        .ok_or_else(|| "short thumbprint must be rejected".to_owned())?;
    assert_eq!(bad_thumb_err.status, 400);

    // 2. verify_detached succeeds for authentic payload & flags tampered payload as invalid.
    let rep_ok = provider
        .verify_detached(b"valid-payload", &sig)
        .map_err(|e| e.detail)?;
    assert!(rep_ok.valid);
    assert_eq!(rep_ok.status_code, 0);
    assert_eq!(rep_ok.skzi_product, "CryptoPro CSP");

    let rep_bad = provider
        .verify_detached(b"tampered-data", &sig)
        .map_err(|e| e.detail)?;
    assert!(!rep_bad.valid);
    assert_ne!(rep_bad.status_code, 0);

    // 3. enhance_cades succeeds and upgrades signature to CAdES-E-A.
    let enhanced = provider
        .enhance_cades(&sig, CadesLevel::CadesEA)
        .map_err(|e| e.detail)?;
    assert!(enhanced.detached);
    assert_eq!(enhanced.level, CadesLevel::CadesEA);
    assert!(!enhanced.der_bytes.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
