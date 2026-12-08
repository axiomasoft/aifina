use super::*;

/// Parses a `1CClientBankExchange 1.03` text file into structured header and document sections.
pub fn parse_client_bank_1c(raw: &[u8]) -> Result<ClientBankExchangeDoc, XmlXsdError> {
    let decoded = decode_client_bank_1c(raw)?;
    let mut header_fields = BTreeMap::new();
    let mut documents = Vec::new();
    let mut current_doc: Option<ClientBankDocument> = None;
    let mut in_account_section = false;
    let mut saw_magic = false;

    for raw_line in decoded.decoded_utf8.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "1CClientBankExchange" {
            saw_magic = true;
            continue;
        }
        if line == "КонецФайла" {
            break;
        }
        if line == "СекцияРасчСчет" {
            in_account_section = true;
            continue;
        }
        if line == "КонецРасчСчет" {
            in_account_section = false;
            continue;
        }
        if line == "КонецДокумента" {
            if let Some(doc) = current_doc.take() {
                documents.push(doc);
            }
            continue;
        }

        if let Some((key, value)) = line.split_once('=') {
            let k = key.trim();
            let v = value.trim();
            if k == "СекцияДокумент" {
                if let Some(prev) = current_doc.take() {
                    documents.push(prev);
                }
                current_doc = Some(ClientBankDocument {
                    doc_type: v.to_owned(),
                    number: None,
                    date: None,
                    amount_minor: None,
                    fields: BTreeMap::new(),
                });
                continue;
            }

            if let Some(doc) = current_doc.as_mut() {
                match k {
                    "Номер" => doc.number = Some(v.to_owned()),
                    "Дата" => doc.date = Some(v.to_owned()),
                    "Сумма" => {
                        doc.amount_minor = Some(parse_decimal_to_minor_i64(v)?);
                    }
                    _ => {}
                }
                doc.fields.insert(k.to_owned(), v.to_owned());
            } else if !in_account_section {
                header_fields.insert(k.to_owned(), v.to_owned());
            }
        }
    }

    if !saw_magic {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "missing '1CClientBankExchange' header line".to_owned(),
        ));
    }

    if let Some(doc) = current_doc.take() {
        documents.push(doc);
    }

    Ok(ClientBankExchangeDoc {
        encoding: decoded.encoding,
        format_version: header_fields.get("ВерсияФормата").cloned(),
        declared_encoding: header_fields.get("Кодировка").cloned(),
        sender: header_fields.get("Отправитель").cloned(),
        receiver: header_fields.get("Получатель").cloned(),
        header_fields,
        documents,
    })
}

/// Parses an exact decimal string (e.g. `"12345.67"` or `"12345,67"`) into signed `i64` minor units
/// using `rust_decimal` (zero floating-point arithmetic).
pub fn parse_decimal_to_minor_i64(raw: &str) -> Result<i64, XmlXsdError> {
    let normalized = raw.trim().replace(',', ".");
    let dec = Decimal::from_str(&normalized).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid decimal amount '{raw}': {err}"))
    })?;
    let scaled = dec
        .checked_mul(Decimal::from(100))
        .ok_or_else(|| XmlXsdError::XmlMalformedOrEncoding(format!("amount overflow: '{raw}'")))?;
    if !scaled.fract().is_zero() {
        return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
            "amount '{raw}' has more than 2 fractional digits"
        )));
    }
    i64::try_from(scaled).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("amount '{raw}' out of i64 range: {err}"))
    })
}
