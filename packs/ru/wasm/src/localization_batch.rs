use super::*;

/// Canonical `aifina:localization@2.0.0` batch evaluation request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizationBatchRequest {
    /// Stable operation or rule-set code inside the RU localization pack.
    pub operation_code: String,
    /// Effective business date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Canonical RFC 8785 JCS policy snapshot loaded from `.atcp/2.0`.
    pub policy_snapshot_json: String,
    /// Canonical RFC 8785 JCS batch of domain facts prefetched by the host.
    pub batch_facts_jcs: String,
}

/// Deterministic output record produced for `aifina:localization@2.0.0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizationEvalItem {
    /// Logical item or rule identifier.
    pub item_key: String,
    /// Canonical RFC 8785 JCS result payload.
    pub result_jcs: String,
    /// Deterministic rule trace digest hex.
    pub rule_trace_sha256: String,
}

/// Aggregated `aifina:localization@2.0.0` batch evaluation response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizationBatchResponse {
    /// Pack digest/version stamp.
    pub pack_version: String,
    /// Ordered deterministic evaluation outputs.
    pub items: Vec<LocalizationEvalItem>,
    /// Canonical RFC 8785 JCS summary envelope.
    pub summary_jcs: String,
}

/// Encode bytes as lowercase hex without extra dependencies.
#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Deterministic `aifina:localization@2.0.0` batch evaluation dispatcher for RU XML & validators.
pub fn evaluate_localization_batch(
    req: &LocalizationBatchRequest,
) -> Result<LocalizationBatchResponse, PackErr> {
    let val = parse_json(&req.batch_facts_jcs)?;
    let obj = crate::json::as_obj(&val, "batch_facts_jcs")?;
    let (item_key, result_jcs) = match req.operation_code.as_str() {
        "ru.edo.universal_message.encode" => {
            let code = edo::universal_messages_us::UniversalMessageCode::from_wire(
                crate::json::req_str(obj, "code")?,
            )?;
            let reason =
                crate::json::opt_str(obj, "reasonText")?.map(alloc::string::ToString::to_string);
            let bytes = edo::universal_messages_us::UniversalMessage {
                code,
                reason_text: reason,
            }
            .encode_cp1251()?;
            (
                code.as_wire().into(),
                crate::json::jcs_obj(&[("xmlCp1251Hex", JVal::Str(hex_encode(&bytes)))]),
            )
        }
        "ru.edo.on_docnpno_503.emit" => {
            let inv = edo::on_docnpno_503_knd1184076::Inventory {
                file_id: crate::json::req_str(obj, "fileId")?,
                date_iso: crate::json::req_str(obj, "date")?,
                document_elements: crate::json::req_str(obj, "documentElements")?,
            };
            let (filename, bytes) = inv.encode_cp1251()?;
            (
                filename.clone(),
                crate::json::jcs_obj(&[
                    ("filename", JVal::Str(filename)),
                    ("xmlCp1251Hex", JVal::Str(hex_encode(&bytes))),
                ]),
            )
        }
        "ru.bank.bic_key_515.validate" => {
            let bic = crate::json::opt_str(obj, "bic")?.unwrap_or("");
            let account = crate::json::opt_str(obj, "account")?.unwrap_or("");
            let inn = crate::json::opt_str(obj, "inn")?.unwrap_or("");
            let uin = crate::json::opt_str(obj, "uin")?.unwrap_or("0");
            let cust_ok = if bic.is_empty() || account.is_empty() {
                true
            } else {
                bank::bic_key_515::valid_customer_account(bic, account)
            };
            let inn_ok = if inn.is_empty() {
                true
            } else {
                bank::bic_key_515::valid_inn(inn)
            };
            let uin_ok = bank::bic_key_515::valid_uin(uin);
            (
                "bic_key_515".into(),
                crate::json::jcs_obj(&[
                    ("customerAccountValid", JVal::Bool(cust_ok)),
                    ("innValid", JVal::Bool(inn_ok)),
                    ("uinValid", JVal::Bool(uin_ok)),
                ]),
            )
        }
        "ru.bank.order_58n.vzs" => {
            let rules =
                bank::order_58n_loader::PaymentRules::from_catalog_jcs(&req.policy_snapshot_json)?;
            let minor = crate::json::req_minor_str(obj, "minor")?;
            let currency = crate::json::req_str(obj, "currency")?;
            let marker = rules.vzs(minor, currency)?;
            (
                "vzs".into(),
                crate::json::jcs_obj(&[("marker", JVal::Str(marker))]),
            )
        }
        "ru.bank.acquiring_5703.settle" => (
            "acquiring_5703".into(),
            bank::ru_acquiring_5703::evaluate(&req.effective_date, &req.policy_snapshot_json, obj)?,
        ),
        "ru.eaeu.statform.emit" => {
            let policy = eaeu::EaeuCompliancePolicy::from_jcs(&req.policy_snapshot_json)?;
            let country = crate::json::req_str(obj, "countryCode")?.into();
            let currency = crate::json::req_str(obj, "currency")?.into();
            let tnved = crate::json::req_str(obj, "tnved10")?.into();
            let weight = crate::json::req_i64(obj, "grossWeightMg")?;
            let invoice = crate::json::req_minor_str(obj, "invoiceMinor")?;
            let qty = crate::json::req_i64(obj, "qtyMicro")?;
            let fx_num = crate::json::req_i64(obj, "fxNum")?;
            let fx_den = crate::json::req_i64(obj, "fxDen")?;
            let pkgs = eaeu::statform_xml::generate_statform_packages(
                &policy,
                (
                    crate::json::req_str(obj, "declarantInn")?,
                    crate::json::req_str(obj, "declarantName")?,
                ),
                (
                    crate::json::req_str(obj, "reportingMonth")?,
                    eaeu::Direction::Export,
                    None,
                ),
                &[eaeu::statform_xml::StatFormLineInput {
                    country_code: country,
                    currency,
                    tnved_10: tnved,
                    gross_weight_mg: weight,
                    invoice_minor: invoice,
                    qty_micro: qty,
                    fx_num,
                    fx_den,
                }],
            )?;
            let first = pkgs
                .first()
                .ok_or_else(|| PackErr::invalid("no statform package emitted"))?;
            (
                "statform_1".into(),
                crate::json::jcs_obj(&[("xmlUtf8Hex", JVal::Str(hex_encode(&first.xml_bytes)))]),
            )
        }
        _ => {
            return Err(PackErr::invalid(
                "unknown aifina:localization@2.0.0 operation_code",
            ));
        }
    };
    let summary_jcs = crate::json::jcs_obj(&[
        ("operationCode", JVal::Str(req.operation_code.clone())),
        ("itemCount", JVal::Int(1)),
    ]);
    Ok(LocalizationBatchResponse {
        pack_version: "ru-2.0.0".into(),
        items: alloc::vec![LocalizationEvalItem {
            item_key,
            result_jcs,
            rule_trace_sha256: "0".repeat(64),
        }],
        summary_jcs,
    })
}
