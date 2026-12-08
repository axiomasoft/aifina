//! Interactive UKEP signing and certified SKZI call parameters.
use super::*;

pub(crate) fn encode_wchar_nul(s: &str) -> Vec<WChar> {
    #[cfg(windows)]
    {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    #[cfg(not(windows))]
    {
        s.chars().map(u32::from).chain(std::iter::once(0)).collect()
    }
}

pub(crate) fn parse_sha1_thumbprint(raw: &str) -> Result<[u8; 20], ProblemDetails> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, ':' | ' ' | '-'))
        .collect();
    let decoded = hex::decode(&cleaned).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid hex SHA-1 certificate thumbprint: {e}"),
        )
    })?;
    let thumb: [u8; 20] = decoded.try_into().map_err(|v: Vec<u8>| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!(
                "SHA-1 certificate thumbprint must decode to 20 bytes, got {}",
                v.len()
            ),
        )
    })?;
    Ok(thumb)
}

pub(crate) fn build_sign_para(
    cades_type: u32,
    signer_cert: *const std::ffi::c_void,
    tsp: Option<&CadesServiceConnectionPara>,
) -> CadesSignPara {
    CadesSignPara {
        dw_size: size_of::<CadesSignPara>() as std::ffi::c_uint,
        dw_cades_type: cades_type,
        p_signer_cert: signer_cert,
        sz_hash_algorithm: GOST_2012_256_OID.as_ptr(),
        h_additional_store: std::ptr::null_mut(),
        p_tsp_connection_para: tsp.map_or(std::ptr::null(), |p| &raw const *p),
        p_proxy_para: std::ptr::null(),
        p_cades_extra_para: std::ptr::null_mut(),
        c_additional_ocsp: 0,
        rg_additional_ocsp: std::ptr::null(),
    }
}

pub(crate) fn build_crypt_sign_para(
    signer_cert: *const std::ffi::c_void,
    rgp_msg_cert: *const *const std::ffi::c_void,
) -> CryptSignMessagePara {
    CryptSignMessagePara {
        cb_size: size_of::<CryptSignMessagePara>() as std::ffi::c_uint,
        dw_msg_encoding_type: ASN_ENCODING,
        p_signing_cert: signer_cert,
        hash_algorithm: CryptAlgorithmIdentifier {
            psz_obj_id: GOST_2012_256_OID.as_ptr(),
            parameters: CryptDataBlob {
                cb_data: 0,
                pb_data: std::ptr::null_mut(),
            },
        },
        pv_hash_aux_info: std::ptr::null(),
        c_msg_cert: 1,
        rgp_msg_cert,
        c_msg_crl: 0,
        rgp_msg_crl: std::ptr::null(),
        c_auth_attr: 0,
        rg_auth_attr: std::ptr::null(),
        c_unauth_attr: 0,
        rg_unauth_attr: std::ptr::null(),
        dw_flags: 0,
        dw_inner_content_type: 0,
    }
}

pub(crate) fn build_tsp_para(uri_w: &[WChar]) -> CadesServiceConnectionPara {
    CadesServiceConnectionPara {
        dw_size: size_of::<CadesServiceConnectionPara>() as std::ffi::c_uint,
        wsz_uri: uri_w.as_ptr(),
        p_auth_para: std::ptr::null(),
    }
}

pub(crate) fn invoke_sign_detached(
    syms: &CadesSymbols,
    digest: &[u8; 32],
    cert_thumbprint_sha1: &[u8; 20],
    cades_type: u32,
    tsa_url: Option<&str>,
) -> Result<Vec<u8>, String> {
    let cert = syms.find_cert_sha1(cert_thumbprint_sha1)?;
    let cert_ptr = cert.0;
    let tsa_w = tsa_url.map(encode_wchar_nul);
    let tsp = tsa_w.as_deref().map(build_tsp_para);
    let cades_para = build_sign_para(cades_type, cert_ptr, tsp.as_ref());
    let sign_msg_para = build_crypt_sign_para(cert_ptr, &raw const cert_ptr);
    let msg_para = CadesSignMessagePara {
        dw_size: size_of::<CadesSignMessagePara>() as std::ffi::c_uint,
        p_sign_message_para: &raw const sign_msg_para,
        p_cades_sign_para: &raw const cades_para,
    };
    syms.sign_hash_detached(&msg_para, digest)
}

pub(crate) fn invoke_verify_detached(
    syms: &CadesSymbols,
    payload: &[u8],
    sig_der: &[u8],
    cades_type: u32,
) -> Result<u32, String> {
    let crypt_verify = CryptVerifyMessagePara {
        cb_size: size_of::<CryptVerifyMessagePara>() as std::ffi::c_uint,
        dw_msg_and_cert_encoding_type: ASN_ENCODING,
        h_crypt_prov: 0,
        pfn_get_signer_certificate: std::ptr::null(),
        pv_get_arg: std::ptr::null(),
    };
    let cades_verify = CadesVerificationPara {
        dw_size: size_of::<CadesVerificationPara>() as std::ffi::c_uint,
        p_message_content_hash: std::ptr::null(),
        p_proxy_para: std::ptr::null(),
        h_store: std::ptr::null_mut(),
        b_reserved2: 0,
        p_reserved3: std::ptr::null_mut(),
        dw_cades_type: cades_type,
        dw_flags: 0,
    };
    let para = CadesVerifyMessagePara {
        dw_size: size_of::<CadesVerifyMessagePara>() as std::ffi::c_uint,
        p_verify_message_para: &raw const crypt_verify,
        p_cades_verify_para: &raw const cades_verify,
    };
    syms.verify_detached_message(&para, payload, sig_der)
}

pub(crate) fn invoke_enhance_cades(
    syms: &CadesSymbols,
    sig_der: &[u8],
    cades_type: u32,
    tsa_url: Option<&str>,
) -> Result<Vec<u8>, String> {
    let tsa_w = tsa_url.map(encode_wchar_nul);
    let tsp = tsa_w.as_deref().map(build_tsp_para);
    let sign_para = build_sign_para(cades_type, std::ptr::null(), tsp.as_ref());
    let enh = CadesEnhanceMessagePara {
        dw_size: size_of::<CadesEnhanceMessagePara>() as std::ffi::c_uint,
        dw_msg_encoding_type: ASN_ENCODING,
        p_cades_sign_para: &raw const sign_para,
    };
    syms.enhance_signature(&enh, sig_der)
}

mod submission;
pub use submission::{
    SignatureSubmission, SigningTarget, VerifiedDetachedBes, prepare_signature, submit_signature,
};
