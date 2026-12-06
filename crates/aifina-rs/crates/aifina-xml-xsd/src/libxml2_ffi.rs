//! Thin (`<= 200 LOC`) hardened FFI wrapper over statically-linked `libxml2 2.15.4`.

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::{ptr, sync::Once};

use aifina_ports::XsdViolation;

/// Disable network access (`XML_PARSE_NONET`).
pub const XML_PARSE_NONET: i32 = 1 << 11;
/// Strip ignorable whitespace nodes (`XML_PARSE_NOBLANKS`).
pub const XML_PARSE_NOBLANKS: i32 = 1 << 8;
/// Compact small text nodes (`XML_PARSE_COMPACT`).
pub const XML_PARSE_COMPACT: i32 = 1 << 16;
/// Suppress stderr errors (`XML_PARSE_NOERROR`).
pub const XML_PARSE_NOERROR: i32 = 1 << 5;
/// Suppress stderr warnings (`XML_PARSE_NOWARNING`).
pub const XML_PARSE_NOWARNING: i32 = 1 << 6;
/// Disable external entity resolution (`XML_PARSE_NO_XXE`, `libxml2 >= 2.13`).
pub const XML_PARSE_NO_XXE: i32 = 1 << 23;
/// Exact hardened parse flag mask passed to `xmlReadMemory`.
pub const SAFE_PARSE_FLAGS: i32 = XML_PARSE_NONET
    | XML_PARSE_NO_XXE
    | XML_PARSE_NOBLANKS
    | XML_PARSE_COMPACT
    | XML_PARSE_NOERROR
    | XML_PARSE_NOWARNING;
const FORBIDDEN_FLAGS: i32 = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 10) | (1 << 19);
const _: () = assert!((SAFE_PARSE_FLAGS & FORBIDDEN_FLAGS) == 0);
/// Hard 50 MiB XML document size ceiling.
pub const MAX_XML_BYTES: usize = 50 * 1024 * 1024;
/// Hard XML element nesting depth ceiling.
pub const MAX_XML_DEPTH: usize = 64;

#[repr(C)]
struct XmlError {
    domain: c_int,
    code: c_int,
    message: *const c_char,
    level: c_int,
    file: *const c_char,
    line: c_int,
    str1: *const c_char,
    str2: *const c_char,
    str3: *const c_char,
    int1: c_int,
    int2: c_int,
}

type ExtLoader = unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void) -> *mut c_void;
type ErrFn = unsafe extern "C" fn(*mut c_void, *const XmlError);

#[allow(unsafe_code)]
unsafe extern "C" {
    fn xmlInitParser();
    fn xmlSetExternalEntityLoader(f: ExtLoader);
    fn xmlReadMemory(
        buf: *const c_char,
        len: c_int,
        url: *const c_char,
        enc: *const c_char,
        opts: c_int,
    ) -> *mut c_void;
    fn xmlFreeDoc(doc: *mut c_void);
    fn xmlSchemaNewMemParserCtxt(buf: *const c_char, len: c_int) -> *mut c_void;
    fn xmlSchemaFreeParserCtxt(ctxt: *mut c_void);
    fn xmlSchemaParse(ctxt: *mut c_void) -> *mut c_void;
    fn xmlSchemaFree(schema: *mut c_void);
    fn xmlSchemaNewValidCtxt(schema: *mut c_void) -> *mut c_void;
    fn xmlSchemaFreeValidCtxt(ctxt: *mut c_void);
    fn xmlSchemaSetValidStructuredErrors(ctxt: *mut c_void, cb: Option<ErrFn>, ctx: *mut c_void);
    fn xmlSchemaValidateDoc(ctxt: *mut c_void, doc: *mut c_void) -> c_int;
}

thread_local! {
    static VIOLATIONS: RefCell<Vec<XsdViolation>> = const { RefCell::new(Vec::new()) };
}
static INIT: Once = Once::new();

#[allow(unsafe_code)]
unsafe extern "C" fn deny_ext(
    _u: *const c_char,
    _i: *const c_char,
    _c: *mut c_void,
) -> *mut c_void {
    ptr::null_mut()
}

#[allow(unsafe_code)]
unsafe extern "C" fn on_error(_ctx: *mut c_void, err: *const XmlError) {
    if err.is_null() {
        return;
    }
    // SAFETY: libxml2 supplies a valid `XmlError` pointer for the duration of this callback.
    let e = unsafe { &*err };
    let message = if e.message.is_null() {
        "XSD validation error".to_owned()
    } else {
        // SAFETY: `e.message` is a NUL-terminated C string owned by libxml2 during this callback.
        unsafe { CStr::from_ptr(e.message) }
            .to_string_lossy()
            .trim()
            .to_owned()
    };
    VIOLATIONS.with(|c| {
        c.borrow_mut().push(XsdViolation {
            line: u32::try_from(e.line.max(0)).unwrap_or(0),
            column: u32::try_from(e.int2.max(0)).unwrap_or(0),
            code: e.code,
            message,
        });
    });
}

/// Pre-FFI filter executed before entering C: rejects oversize, NUL/UTF-16/UTF-32, and DTD/ENTITY.
pub fn precheck_xml_safety(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_XML_BYTES {
        return Err("xml_size_out_of_bounds");
    }
    if bytes.contains(&0) || bytes.starts_with(&[0xFE, 0xFF]) || bytes.starts_with(&[0xFF, 0xFE]) {
        return Err("doctype_or_entity_forbidden");
    }
    let up: Vec<u8> = bytes.iter().map(u8::to_ascii_uppercase).collect();
    if up.windows(9).any(|w| w == b"<!DOCTYPE") || up.windows(8).any(|w| w == b"<!ENTITY") {
        return Err("doctype_or_entity_forbidden");
    }
    Ok(())
}

/// Validates UTF-8 `xml` against `xsd` via statically-linked `libxml2 2.15.4`.
#[allow(unsafe_code)]
pub fn validate_xml_against_xsd_libxml2(
    xml: &[u8],
    xsd: &[u8],
) -> Result<Vec<XsdViolation>, String> {
    precheck_xml_safety(xml).map_err(str::to_owned)?;
    precheck_xml_safety(xsd).map_err(str::to_owned)?;
    INIT.call_once(|| {
        // SAFETY: One-time global libxml2 initialization and external-entity loader lockdown.
        unsafe {
            xmlInitParser();
            xmlSetExternalEntityLoader(deny_ext);
        }
    });
    let xlen = c_int::try_from(xml.len()).map_err(|_| "xml_size_out_of_bounds")?;
    let slen = c_int::try_from(xsd.len()).map_err(|_| "xml_size_out_of_bounds")?;
    VIOLATIONS.with(|c| c.borrow_mut().clear());
    // SAFETY: Valid slices + lengths; every libxml2 pointer is freed on all paths before return.
    unsafe {
        let doc = xmlReadMemory(
            xml.as_ptr().cast(),
            xlen,
            ptr::null(),
            c"UTF-8".as_ptr(),
            SAFE_PARSE_FLAGS,
        );
        if doc.is_null() {
            return Err("xml_malformed".to_owned());
        }
        let pctx = xmlSchemaNewMemParserCtxt(xsd.as_ptr().cast(), slen);
        if pctx.is_null() {
            xmlFreeDoc(doc);
            return Err("xsd_parser_alloc_failed".to_owned());
        }
        let schema = xmlSchemaParse(pctx);
        xmlSchemaFreeParserCtxt(pctx);
        if schema.is_null() {
            xmlFreeDoc(doc);
            return Err("xsd_compile_failed".to_owned());
        }
        let vctx = xmlSchemaNewValidCtxt(schema);
        if vctx.is_null() {
            xmlSchemaFree(schema);
            xmlFreeDoc(doc);
            return Err("xsd_valid_ctxt_alloc_failed".to_owned());
        }
        xmlSchemaSetValidStructuredErrors(vctx, Some(on_error), ptr::null_mut());
        let rc = xmlSchemaValidateDoc(vctx, doc);
        xmlSchemaFreeValidCtxt(vctx);
        xmlSchemaFree(schema);
        xmlFreeDoc(doc);
        let mut out = VIOLATIONS.with(|c| std::mem::take(&mut *c.borrow_mut()));
        if rc != 0 && out.is_empty() {
            out.push(XsdViolation {
                line: 0,
                column: 0,
                code: rc,
                message: "XSD invalid".into(),
            });
        }
        Ok(out)
    }
}
