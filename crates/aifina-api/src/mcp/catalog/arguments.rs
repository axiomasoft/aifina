//! Closed argument schemas shared by the declarations and call validation.
use serde_json::{Value, json};

/// A field in a bounded tool argument object.
#[derive(Clone, Copy, Debug)]
pub struct ToolArgument {
    /// Business argument name.
    pub name: &'static str,
    /// Required on invocation.
    pub required: bool,
    /// Wire type.
    pub kind: ArgumentKind,
}

/// Supported schema primitives.
#[derive(Clone, Copy, Debug)]
pub enum ArgumentKind {
    /// UTF-8 string.
    Text,
    /// Canonical prefixed Crockford identifier.
    PrefixedUlid,
    /// ISO currency and decimal-string minor units.
    Money,
    /// Prefixed ULID of a particular resource.
    Resource(&'static str),
    /// Fixed set of accepted values.
    Choice(&'static [&'static str]),
    /// Date in YYYY-MM-DD format.
    Date,
    /// Immutable content address.
    Blob,
    /// Nonnegative minor units as an i64 decimal string, with a lower bound.
    Minor(i64),
    /// Positive JSON integer bounded by the schema.
    PositiveInteger(u64),
    /// A typed scenario for a management ledger projection.
    Scenario,
    /// Proposed close postings for the OSV preview.
    Postings,
    /// Semantic query metric identifiers.
    Metrics,
}

impl ArgumentKind {
    pub(super) fn schema(self) -> Value {
        match self {
            Self::Choice(values) => json!({"type":"string","enum":values}),
            Self::Resource(prefix) => {
                json!({"type":"string","pattern":format!("^{prefix}_[0-7][0-9A-HJKMNP-TV-Z]{{25}}$")})
            }
            Self::Date => json!({"type":"string","format":"date"}),
            Self::Blob => json!({"type":"string","pattern":"^vault://sha256/[0-9a-f]{64}$"}),
            Self::Minor(min) => {
                json!({"type":"string","pattern":if min == 0 {"^(0|[1-9][0-9]{0,18})$"} else {"^[1-9][0-9]{0,18}$"}})
            }
            Self::PositiveInteger(max) => json!({"type":"integer","minimum":1,"maximum":max}),
            Self::Metrics => {
                json!({"type":"array","minItems":1,"maxItems":32,"items":{"type":"string","pattern":"^[a-z][a-z0-9_.]{2,63}$"}})
            }
            Self::Scenario => crate::mcp::catalog::scenario_schema::schema(),
            Self::Postings => crate::mcp::catalog::scenario_schema::postings(),
            Self::Text => json!({"type":"string"}),
            Self::PrefixedUlid => {
                json!({"type":"string","format":"PrefixedUlid","pattern":"^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$"})
            }
            Self::Money => json!({"type":"object","additionalProperties":false,
            "required":["minor","currency"],"properties":{
                "minor":{"type":"string","pattern":"^(0|-?[1-9][0-9]*)$"},
                "currency":{"type":"string","pattern":"^[A-Z]{3}$"}
            }}),
        }
    }

    pub(super) fn accepts(self, v: &Value) -> bool {
        use aifina_core::{BusinessDate, Money, PrefixedUlid};
        let text = v.as_str();
        match self {
            Self::Scenario => {
                aifina_analytics::adapters::reports::copilot::valid_scenario(&v.to_string())
            }
            Self::Postings => v.as_array().is_some_and(|a| {
                a.iter().all(|p| {
                    p.as_object().is_some_and(|m| m.len() == 3)
                        && Self::Resource("acc").accepts(&p["debit"])
                        && Self::Resource("acc").accepts(&p["credit"])
                        && Self::Money.accepts(&p["amount"])
                })
            }),
            Self::Text => v.is_string(),
            Self::PrefixedUlid => text.is_some_and(|s| PrefixedUlid::parse(s).is_ok()),
            Self::Resource(prefix) => {
                text.is_some_and(|s| PrefixedUlid::parse(s).is_ok_and(|id| id.prefix() == prefix))
            }
            Self::Money => {
                v.as_object().is_some_and(|m| m.len() == 2)
                    && serde_json::from_value::<Money>(v.clone()).is_ok()
            }
            Self::Choice(choices) => text.is_some_and(|s| choices.contains(&s)),
            Self::Date => text.is_some_and(|s| BusinessDate::parse(s).is_ok()),
            Self::Blob => {
                text.is_some_and(|s| s.parse::<crate::mcp::claim_check::ClaimCheckUri>().is_ok())
            }
            Self::Minor(min) => text.is_some_and(|s| {
                s.parse::<i64>()
                    .is_ok_and(|n| n >= min && n.to_string() == s)
            }),
            Self::PositiveInteger(max) => v.as_u64().is_some_and(|n| (1..=max).contains(&n)),
            Self::Metrics => v.as_array().is_some_and(|ids| {
                (1..=32).contains(&ids.len())
                    && ids.iter().all(|v| {
                        v.as_str().is_some_and(|s| {
                            (3..=64).contains(&s.len())
                                && s.as_bytes()[0].is_ascii_lowercase()
                                && s.bytes().all(|b| {
                                    b.is_ascii_lowercase()
                                        || b.is_ascii_digit()
                                        || matches!(b, b'_' | b'.')
                                })
                        })
                    })
            }),
        }
    }
}

impl ToolArgument {
    pub(super) fn schema(&self) -> Value {
        let mut schema = self.kind.schema();
        schema["x-provenance"] = json!(match self.kind {
            ArgumentKind::Resource(_) | ArgumentKind::PrefixedUlid | ArgumentKind::Blob =>
                "server_resolved",
            ArgumentKind::Minor(_)
            | ArgumentKind::Money
            | ArgumentKind::Date
            | ArgumentKind::PositiveInteger(_) => "optimistic_assertion",
            ArgumentKind::Choice(_) => "enum_closed",
            _ => "llm_free",
        });
        schema
    }
}

const fn required(name: &'static str, kind: ArgumentKind) -> ToolArgument {
    ToolArgument {
        name,
        kind,
        required: true,
    }
}
use ArgumentKind::{Blob, Choice, Date, Metrics, Minor, Money, PositiveInteger, Resource, Text};
pub(super) const NONE: &[ToolArgument] = &[];
pub(super) const CURSOR: &[ToolArgument] = &[ToolArgument {
    name: "cursor",
    required: false,
    kind: Text,
}];
pub(super) const ACCOUNT_CODE: &[ToolArgument] = &[required("account_code", Text)];
pub(super) const ENTRY_ID: &[ToolArgument] = &[required("entry_id", Resource("jrn"))];
pub(super) const DOC_ID: &[ToolArgument] = &[required("doc_id", Resource("doc"))];
pub(super) const PARTY_ID: &[ToolArgument] = &[required("party_id", Resource("pty"))];
pub(super) const PERIOD: &[ToolArgument] = &[required("period", Text)];
pub(super) const WHATIF: &[ToolArgument] =
    &[PERIOD[0], required("scenario", ArgumentKind::Scenario)];
pub(super) const PREVIEW: &[ToolArgument] = &[
    PERIOD[0],
    ToolArgument {
        name: "postings",
        required: false,
        kind: ArgumentKind::Postings,
    },
];
pub(super) const BLOB: &[ToolArgument] = &[required("blob_ref", Blob)];
pub(super) const CONNECTOR_ID: &[ToolArgument] =
    &[required("connector_id", ArgumentKind::PrefixedUlid)];
pub(super) const TX_ID: &[ToolArgument] = &[required("transaction_id", Resource("pay"))];
pub(super) const AMOUNT: &[ToolArgument] = &[required("amount", Money)];
pub(super) const ASSET_ID: &[ToolArgument] = &[required("asset_id", Resource("ast"))];
pub(super) const LOT_ID: &[ToolArgument] = &[required("lot_id", Resource("stk"))];
pub(super) const MARKING: &[ToolArgument] = &[required("marking_code", Text)];
pub(super) const EMPLOYEE_ID: &[ToolArgument] = &[required("employee_id", Resource("pty"))];
pub(super) const DOMAIN: &[ToolArgument] = &[required(
    "domain",
    Choice(&[
        "gl",
        "bank",
        "edo",
        "tax",
        "fa",
        "inv",
        "payroll",
        "skd_close",
    ]),
)];
pub(super) const SEARCH: &[ToolArgument] = &[
    required("query", Text),
    required("economic_date", Date),
    ToolArgument {
        name: "knowledge_date",
        kind: Date,
        required: false,
    },
];
pub(super) const DEAL: &[ToolArgument] = &[required("dealUuid", Text)];

pub(super) const POST_DOC: &[ToolArgument] = &[
    DOC_ID[0],
    required("accounting_date", Date),
    required("cost_account", Choice(&["20.01", "25", "26", "44.01"])),
    required("expected_gross_minor", Minor(1)),
    required("expected_vat_minor", Minor(0)),
    required(
        "vat_rate_code",
        Choice(&["VAT_22", "VAT_10", "VAT_7", "VAT_5", "VAT_0", "VAT_EXEMPT"]),
    ),
    required("expected_revision", PositiveInteger(9_007_199_254_740_991)),
    ToolArgument {
        name: "vaulter_blob_ref",
        required: false,
        kind: Blob,
    },
];
pub(super) const QUERY: &[ToolArgument] = &[
    required("book_code", Choice(&["RSBU", "MGMT", "MGMT_ELIM"])),
    required("metric_ids", Metrics),
    required("as_of_date", Date),
    required("limit", PositiveInteger(500)),
    CURSOR[0],
];
