//! Streaming projections of EnterpriseData catalogs and documents.
use std::io::Read;

use aifina_core::{CurrencyCode, Money};
use quick_xml::events::Event;
use serde::Serialize;

use crate::afmig_unpacker::enterprise_data::visit_enterprise_data;
use crate::encoding_1c::parse_decimal_to_minor_i64;
use crate::{EnterpriseDataSummary, XmlXsdError};

/// Normalized EnterpriseData object category.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum EnterpriseKind {
    /// A master-data record.
    Catalog,
    /// A business document.
    Document,
}

/// Business fields recovered from one Body object. Descriptions may be sensitive.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct EnterpriseRecord {
    /// Catalog or document.
    pub kind: EnterpriseKind,
    /// Donor metadata type without its namespace or category prefix.
    pub object_type: String,
    /// Donor reference, usually a GUID.
    pub reference: String,
    /// Optional human-readable name.
    pub description: Option<String>,
    /// Document total in the declared or functional currency.
    pub amount: Option<Money>,
}

fn invalid(reason: &str) -> XmlXsdError {
    XmlXsdError::AfmigContainerInvalid(reason.into())
}

#[derive(Default)]
struct Fields {
    reference: Option<String>,
    description: Option<String>,
    total: Option<String>,
    currency: Option<String>,
}

impl Fields {
    fn slot(&mut self, field: &[u8]) -> Option<&mut Option<String>> {
        match std::str::from_utf8(field).ok()? {
            "Ref" | "Ссылка" | "GUID" | "УникальныйИдентификатор" => {
                Some(&mut self.reference)
            }
            "Description" | "Наименование" => Some(&mut self.description),
            "Amount" | "СуммаДокумента" | "Сумма" => Some(&mut self.total),
            "Currency" | "Валюта" | "ВалютаДокумента" => {
                Some(&mut self.currency)
            }
            _ => None,
        }
    }
}

/// Visits each complete object using the inspector's guarded event reader. Consumers
/// commit results only after the final format/version validation succeeds.
pub fn stream_enterprise_data(
    source: impl Read,
    functional_currency: CurrencyCode,
    mut emit: impl FnMut(EnterpriseRecord) -> Result<(), XmlXsdError>,
) -> Result<EnterpriseDataSummary, XmlXsdError> {
    let mut object = None;
    let mut fields = Fields::default();
    let mut keys = false;
    let mut field = None;
    let mut value = String::new();
    let mut saw_body = false;
    let summary = visit_enterprise_data(source, |event, depth| {
        let Some(depth) = depth else {
            if let Event::Start(e) | Event::Empty(e) = event
                && e.local_name().as_ref() == b"Body"
            {
                if saw_body {
                    return Err(invalid("duplicate EnterpriseData Body"));
                }
                saw_body = true;
            }
            return Ok(());
        };
        match event {
            Event::Start(e) | Event::Empty(e) if depth == 0 => {
                let local = e.local_name();
                let name = std::str::from_utf8(local.as_ref())
                    .map_err(|_| invalid("invalid object name"))?;
                let (prefix, name) = name
                    .split_once('.')
                    .ok_or_else(|| invalid("missing object type"))?;
                let kind = match prefix {
                    "Catalog" | "Справочник" => EnterpriseKind::Catalog,
                    "Document" | "Документ" => EnterpriseKind::Document,
                    _ => return Err(invalid("unsupported EnterpriseData object category")),
                };
                if matches!(event, Event::Empty(_)) || name.is_empty() {
                    return Err(invalid("empty EnterpriseData object"));
                }
                object = Some((kind, name.to_owned()));
                fields = Fields::default();
            }
            Event::Start(e) if depth == 1 || (keys && depth == 2) => {
                let name = e.local_name();
                if depth == 1
                    && matches!(
                        std::str::from_utf8(name.as_ref()),
                        Ok("KeyProperties" | "KeyFields" | "КлючевыеСвойства")
                    )
                {
                    keys = true;
                } else if fields.slot(name.as_ref()).is_some() {
                    field = Some((depth + 1, name.as_ref().to_vec()));
                    value.clear();
                }
            }
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)
                if field.as_ref().is_some_and(|(d, _)| *d == depth) =>
            {
                let part = match event {
                    Event::Text(t) => t
                        .xml10_content()
                        .map_err(|_| invalid("invalid field text"))?,
                    Event::CData(t) => t.decode().map_err(|_| invalid("invalid CDATA"))?,
                    Event::GeneralRef(r) => {
                        let entity =
                            format!("&{};", r.decode().map_err(|_| invalid("invalid entity"))?);
                        quick_xml::escape::unescape(&entity)
                            .map_err(|_| invalid("unknown XML entity"))?
                            .into_owned()
                            .into()
                    }
                    _ => return Err(invalid("invalid field")),
                };
                if value.len() + part.len() > 256 * 1024 {
                    return Err(invalid("EnterpriseData field too long"));
                }
                value.push_str(&part);
            }
            Event::End(_) if field.as_ref().is_some_and(|(d, _)| *d == depth) => {
                if let Some((_, name)) = field.take()
                    && let Some(slot) = fields.slot(&name)
                {
                    let text = value.trim();
                    if slot.as_deref().is_some_and(|prior| prior != text) {
                        return Err(invalid("conflicting EnterpriseData fields"));
                    }
                    *slot = Some(text.to_owned());
                }
            }
            Event::End(_) if depth == 2 => keys = false,
            Event::End(_) if depth == 1 => {
                let (kind, object_type) = object.take().ok_or_else(|| invalid("missing object"))?;
                let reference = fields
                    .reference
                    .take()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("missing object reference"))?;
                let currency = fields
                    .currency
                    .as_deref()
                    .map(CurrencyCode::parse)
                    .transpose()
                    .map_err(|_| invalid("invalid document currency"))?
                    .unwrap_or(functional_currency);
                let amount = fields
                    .total
                    .as_deref()
                    .map(|total| {
                        if !matches!(
                            currency.as_str(),
                            "RUB" | "USD" | "EUR" | "KZT" | "AED" | "CNY"
                        ) {
                            return Err(invalid("unsupported currency minor-unit scale"));
                        }
                        Money::new(parse_decimal_to_minor_i64(total)?, currency)
                            .map_err(|_| invalid("document total out of range"))
                    })
                    .transpose()?;
                emit(EnterpriseRecord {
                    kind,
                    object_type,
                    reference,
                    description: fields.description.take(),
                    amount,
                })?;
            }
            _ => {}
        }
        Ok(())
    })?;
    if !saw_body {
        return Err(invalid("missing EnterpriseData Body"));
    }
    Ok(summary)
}
