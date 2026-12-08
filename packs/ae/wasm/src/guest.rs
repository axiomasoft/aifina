//! WIT adapter for the two country procedures.
use crate::{
    json::{JVal, as_obj, parse_json, req_minor_str, req_obj, req_str},
    math::PackErr,
};
use alloc::{collections::BTreeMap, format, string::String, vec, vec::Vec};

wit_bindgen::generate!({
    path: "../../../contracts/wit/aifina-tax.wit",
    world: "country-tax-pack",
});

use exports::aifina::tax::streaming::{Guest as StreamGuest, GuestStreamCompiler};
struct GuestPack;
struct Compiler {
    form: String,
    version: String,
    period: String,
    boxes: Vec<TagAggregate>,
}

impl From<PackErr> for PackError {
    fn from(e: PackErr) -> Self {
        Self {
            code: e.code,
            detail: e.detail,
            hint: e.hint,
        }
    }
}
fn values(boxes: &[TagAggregate]) -> Result<BTreeMap<String, i64>, PackError> {
    let mut totals = BTreeMap::new();
    for b in boxes {
        if totals.insert(b.tag_code.clone(), b.total_minor).is_some() {
            return Err(PackErr::invalid("duplicate tag aggregate").into());
        }
    }
    Ok(totals)
}
impl Guest for GuestPack {
    fn run_period_procedure(code: String, snapshot: String) -> Result<Vec<LedgerDelta>, PackError> {
        let input = parse_json(&snapshot)?;
        let obj = as_obj(&input, "batch")?;
        let delta = |kind: &str,
                     tag: &str,
                     amount: i64,
                     metadata_json: String|
         -> Result<LedgerDelta, PackError> {
            Ok(LedgerDelta {
                entry_kind: kind.into(),
                sign: if amount < 0 { -1 } else { 1 },
                base_minor: 0,
                tax_minor: amount
                    .unsigned_abs()
                    .try_into()
                    .map_err(|_| PackErr::invalid("delta overflow"))?,
                gl_account_code: None,
                tags: vec![(tag.into(), 1)],
                metadata_json,
            })
        };
        match code.as_str() {
            "AE_CT_SBR_COMPUTE" => {
                let (tax, breached) = crate::corporate_tax(obj)?;
                Ok(vec![delta(
                    "TAX_OUTPUT",
                    "AE:CT:TAX_PAYABLE",
                    tax,
                    format!("{{\"sbr_breached\":{breached}}}"),
                )?])
            }
            "AE_VAT201_COMPILE" => {
                let mut boxes = BTreeMap::new();
                for (tag, value) in req_obj(obj, "boxes")? {
                    let m = as_obj(value, "box")?;
                    if req_str(m, "currency")? != "AED" {
                        return Err(PackErr::invalid("VAT201 requires AED").into());
                    }
                    boxes.insert(tag.clone(), req_minor_str(m, "minor")?);
                }
                let (out, inc, net) = crate::vat_totals(&boxes)?;
                [
                    ("AE:VAT201:BOX12:TOTAL_OUT", out),
                    ("AE:VAT201:BOX13:TOTAL_IN", inc),
                    ("AE:VAT201:BOX14:NET", net),
                ]
                .into_iter()
                .map(|(tag, n)| delta("TAX_BASE", tag, n, "{}".into()))
                .collect()
            }
            _ => Err(PackErr::invalid("unknown period procedure").into()),
        }
    }
    fn compile_return(
        form: String,
        version: String,
        period: String,
        boxes: Vec<TagAggregate>,
        batch: String,
    ) -> Result<ReturnOutput, PackError> {
        as_obj(&parse_json(&batch)?, "filing batch")?;
        let payload_bytes = crate::vat201(&form, &version, &period, &values(&boxes)?)?;
        Ok(ReturnOutput {
            form_code: form,
            format_version: version,
            encoding: "UTF-8".into(),
            payload_bytes,
            boxes,
        })
    }
}
impl StreamGuest for GuestPack {
    type StreamCompiler = Compiler;
}
impl GuestStreamCompiler for Compiler {
    fn new(
        form: String,
        version: String,
        period: String,
        _header: String,
        boxes: Vec<TagAggregate>,
    ) -> Self {
        Self {
            form,
            version,
            period,
            boxes,
        }
    }
    fn push_chunk(&self, _section: String, chunk: String) -> Result<Vec<u8>, PackError> {
        match parse_json(&chunk)? {
            JVal::Array(rows) if rows.len() <= 2000 => Ok(Vec::new()),
            _ => Err(PackErr::invalid("expected up to 2000 VAT201 detail rows").into()),
        }
    }
    fn finish(&self) -> Result<Vec<u8>, PackError> {
        Ok(crate::vat201(
            &self.form,
            &self.version,
            &self.period,
            &values(&self.boxes)?,
        )?)
    }
}
export!(GuestPack);

// Host lowering of this batch WIT world allocates fresh, aligned arrays.
// Use the existing no-std guest's allocation contract for WASI p2.
fn alloc_aligned<T>(new_len: usize) -> *mut u8 {
    let count = new_len.div_ceil(core::mem::size_of::<T>());
    let mut v = Vec::<T>::with_capacity(count);
    let ptr = v.as_mut_ptr().cast::<u8>();
    core::mem::forget(v);
    ptr
}

#[unsafe(export_name = "cabi_realloc")]
extern "C" fn cabi_realloc(
    _old_ptr: *mut u8,
    old_len: usize,
    align: usize,
    new_len: usize,
) -> *mut u8 {
    if old_len != 0 {
        core::arch::wasm32::unreachable();
    }
    if new_len == 0 {
        return core::ptr::without_provenance_mut(align);
    }
    match align {
        1 => alloc_aligned::<u8>(new_len),
        2 => alloc_aligned::<u16>(new_len),
        4 => alloc_aligned::<u32>(new_len),
        8 => alloc_aligned::<u64>(new_len),
        16 => alloc_aligned::<u128>(new_len),
        _ => core::arch::wasm32::unreachable(),
    }
}
