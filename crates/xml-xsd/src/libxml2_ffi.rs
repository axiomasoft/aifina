//! Thin (`<= 200 LOC`) hardened FFI wrapper over the configured `libxml2` build.

use aifina_ports::XsdViolation;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::{cell::RefCell, ptr, sync::Once};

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
    _domain: c_int,
    code: c_int,
    message: *const c_char,
    _level: c_int,
    _file: *const c_char,
    line: c_int,
    _strs: [*const c_char; 3],
    _int1: c_int,
    int2: c_int,
}
type ExtLoader = unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void) -> *mut c_void;
type ErrFn = unsafe extern "C" fn(*mut c_void, *const XmlError);
#[allow(unsafe_code)]
unsafe extern "C" {
    fn xmlInitParser();
    fn xmlSetExternalEntityLoader(f: ExtLoader);
    fn xmlReadMemory(
        b: *const c_char,
        l: c_int,
        u: *const c_char,
        e: *const c_char,
        o: c_int,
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

pub(crate) struct CompiledSchema(*mut c_void);
impl Drop for CompiledSchema {
    fn drop(&mut self) {
        #[expect(unsafe_code, reason = "free compiled libxml2 schema on drop")]
        // SAFETY: `self.0` was allocated by `xmlSchemaParse` and exclusively owned here.
        unsafe {
            xmlSchemaFree(self.0)
        }
    }
}
fn nz(p: *mut c_void, e: &str) -> Result<*mut c_void, String> {
    (!p.is_null()).then_some(p).ok_or_else(|| e.into())
}
#[expect(unsafe_code, reason = "libxml2 schema parse FFI boundary")]
pub(crate) fn compile_xsd_schema(xsd: &[u8]) -> Result<CompiledSchema, String> {
    precheck_xml_safety(xsd).map_err(str::to_owned)?;
    // SAFETY: One-time global libxml2 initialization and external-entity loader lockdown.
    INIT.call_once(|| unsafe {
        xmlInitParser();
        xmlSetExternalEntityLoader(deny_ext);
    });
    let slen = c_int::try_from(xsd.len()).map_err(|_| "xml_size_out_of_bounds")?;
    // SAFETY: `xsd` is a valid non-empty buffer with `slen <= i32::MAX`.
    unsafe {
        let pctx = nz(
            xmlSchemaNewMemParserCtxt(xsd.as_ptr().cast(), slen),
            "xsd_parser_alloc_failed",
        )?;
        let s = xmlSchemaParse(pctx);
        xmlSchemaFreeParserCtxt(pctx);
        Ok(CompiledSchema(nz(s, "xsd_compile_failed")?))
    }
}
#[expect(unsafe_code, reason = "libxml2 validation against compiled schema")]
pub(crate) fn validate_with_compiled(
    xml: &[u8],
    schema: &CompiledSchema,
) -> Result<Vec<XsdViolation>, String> {
    precheck_xml_safety(xml).map_err(str::to_owned)?;
    let xlen = c_int::try_from(xml.len()).map_err(|_| "xml_size_out_of_bounds")?;
    VIOLATIONS.with(|c| c.borrow_mut().clear());
    let p = xml.as_ptr().cast();
    let enc = c"UTF-8".as_ptr();
    // SAFETY: Valid slice + live `CompiledSchema`; doc and valid ctxt freed before return.
    unsafe {
        let doc = nz(
            xmlReadMemory(p, xlen, ptr::null(), enc, SAFE_PARSE_FLAGS),
            "xml_malformed",
        )?;
        let vctx = xmlSchemaNewValidCtxt(schema.0);
        if vctx.is_null() {
            xmlFreeDoc(doc);
            return Err("xsd_valid_ctxt_alloc_failed".into());
        }
        xmlSchemaSetValidStructuredErrors(vctx, Some(on_error), ptr::null_mut());
        let rc = xmlSchemaValidateDoc(vctx, doc);
        xmlSchemaFreeValidCtxt(vctx);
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
/// Validates UTF-8 `xml` against `xsd` via the linked `libxml2` library.
pub fn validate_xml_against_xsd_libxml2(
    xml: &[u8],
    xsd: &[u8],
) -> Result<Vec<XsdViolation>, String> {
    crate::validate_cached_libxml2(xml, xsd)
}
