//! SQL boundary fixtures shared by the PG and encrypted SQLite integration targets.
use aifina_core::{JournalEntryId, PrefixedUlid, canonicalize_jcs_string};
use serde_json::{Value, json};

/// Cases that must fail even when the caller bypasses the Rust posting pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// A balanced group used to test projection restart.
    Balanced,
    /// Attempt to commit an unsealed entry.
    MissingSeal,
    /// Point the header to a different seal.
    ForeignSeal,
    /// Reference a debit line as a credit endpoint.
    MisdirectedPair,
    /// Preserve the total while moving one unit between debit endpoints.
    ShiftedAllocation,
    /// Give an ordinary line a negative quantity.
    WrongSign,
    /// Place a management account in the elimination book.
    WrongBook,
}
/// Native refusal for the tested constraint.
impl Probe {
    /// Accepted diagnostic from the engine's first applicable constraint.
    pub fn diagnostic(self, message: &str) -> bool {
        match self {
            Self::Balanced => false,
            Self::MissingSeal => message.contains("FOREIGN KEY") || message.contains("foreign key"),
            Self::ForeignSeal => {
                message.contains("CHECK constraint") || message.contains("check constraint")
            }
            Self::MisdirectedPair => message.contains("ERR_CORR_PAIR_ENDPOINT"),
            Self::ShiftedAllocation => message.contains("ERR_CORR_PAIR_SUM_MISMATCH"),
            Self::WrongSign => message.contains("ERR_JOURNAL_SIGN"),
            Self::WrongBook => message.contains("ERR_ACCOUNT_VERSION_MISSING"),
        }
    }
}
/// Fresh snapshot with a funded debit split across two lines, for checking endpoint totals.
pub fn snapshot(original: &Value, case: Probe) -> Result<(String, String), String> {
    let id = JournalEntryId::generate().to_string();
    let mut group = original.clone();
    let mgmt = group["posting"]["entries"]
        .as_array()
        .ok_or("entries")?
        .iter()
        .position(|e| e["bookCode"] == "MGMT")
        .ok_or("missing management book")?;
    let currency = group["posting"]["functionalCurrency"].clone();
    let money = |n: i64| json!({"minor":n.to_string(),"currency":currency});
    let mut entry = group["posting"]["entries"][mgmt].clone();
    let mut identity = group["identities"][mgmt].clone();
    let lines = entry["lines"].as_array().ok_or("lines")?;
    let debit = lines
        .iter()
        .position(|l| l["leg"]["side"] == "debit")
        .ok_or("missing debit")?;
    let credit = lines
        .iter()
        .position(|l| l["leg"]["side"] == "credit")
        .ok_or("missing credit")?;
    let mut legs = vec![
        lines[debit].clone(),
        lines[debit].clone(),
        lines[credit].clone(),
    ];
    for (i, l) in legs.iter_mut().enumerate() {
        let n = if i == 2 { 10 } else { 5 };
        l["leg"]["amount"] = money(n);
        l["leg"]["baseAmount"] = money(n);
        l["nuAmount"] = money(0);
        l["qtyMicro"] = json!("0");
    }
    if case == Probe::WrongSign {
        legs[0]["qtyMicro"] = json!("-1")
    }
    if case == Probe::WrongBook {
        entry["bookCode"] = json!("MGMT_ELIM")
    }
    entry["lines"] = json!(legs);
    let mut pairs = vec![];
    for (i, base) in (1..=2).zip(if case == Probe::ShiftedAllocation {
        [6, 4]
    } else {
        [5, 5]
    }) {
        pairs.push(json!({"debitLineNo":i,"creditLineNo":if case==Probe::MisdirectedPair{2}else{3},"baseAmount":money(base),"nuAmount":money(0)}))
    }
    entry["pairs"] = json!(pairs);
    let new_id = |prefix| {
        PrefixedUlid::generate(prefix)
            .map(|id| id.to_string())
            .map_err(|e| e.to_string())
    };
    identity["id"] = json!(JournalEntryId::generate());
    identity["pairIds"] = json!([new_id("jcp")?, new_id("jcp")?]);
    identity["lineIds"] = json!([new_id("jln")?, new_id("jln")?, new_id("jln")?]);
    identity["analyticSlices"] = json!([
        identity["analyticSlices"][debit],
        identity["analyticSlices"][debit],
        identity["analyticSlices"][credit]
    ]);
    group["id"] = json!(id);
    group["identities"] = json!([identity]);
    group["posting"]["entries"] = json!([entry]);
    group["posting"]["reconBridgeCode"] = json!(if case == Probe::WrongBook {
        "INTERCOMPANY_ELIMINATION"
    } else {
        "SCOPE_MGMT_ONLY"
    });
    Ok((
        id,
        canonicalize_jcs_string(&group).map_err(|e| e.to_string())?,
    ))
}

/// Original and incomplete full reversal. The omitted leg has only a tax valuation.
pub fn omitted_tax_line(
    original: &Value,
    version: &str,
) -> Result<[String; 2], Box<dyn std::error::Error>> {
    use aifina_core::{Money, QtyMicro};
    use aifina_ledger::{
        application::rollup_projection_builder::analytic_slice,
        domain::{
            coa::BookScope,
            journal::{
                ReconBridgeCode,
                sealed::{EntryIdentity, SealedGroup},
                storno::{Reversal, StornoMode, StornoScope, reverse_full_entry},
            },
        },
    };
    let (_, raw) = snapshot(original, Probe::Balanced)?;
    let mut group: SealedGroup = serde_json::from_str(&raw)?;
    let mut statutory = group.posting.entries[0].clone();
    statutory.book_code = BookScope::Rsbu;
    for l in &mut statutory.lines {
        l.leg.account_version_id = PrefixedUlid::parse(version)?
    }
    let mut extra = statutory.lines[0].clone();
    extra.leg.amount.minor = 0;
    extra.leg.base_amount.minor = 0;
    extra.qty_micro = QtyMicro(0);
    extra.nu_amount = Money::new(23, group.posting.functional_currency)?;
    statutory.lines.push(extra);
    group.posting.entries.insert(0, statutory);
    group.posting.tax_period_nu = Some("2026-Q1".into());
    group.posting.recon_bridge_code = ReconBridgeCode::TimingAccrualDiff;
    let identities =
        |group: &SealedGroup| -> Result<Vec<EntryIdentity>, Box<dyn std::error::Error>> {
            let mut ids = vec![];
            for entry in &group.posting.entries {
                ids.push(EntryIdentity {
                    id: JournalEntryId::generate(),
                    line_ids: entry
                        .lines
                        .iter()
                        .map(|_| PrefixedUlid::generate("jln"))
                        .collect::<Result<_, _>>()?,
                    pair_ids: entry
                        .pairs
                        .iter()
                        .map(|_| PrefixedUlid::generate("jcp"))
                        .collect::<Result<_, _>>()?,
                    analytic_slices: entry
                        .lines
                        .iter()
                        .map(analytic_slice)
                        .collect::<Result<_, _>>()?,
                    reversal: None,
                    entry_kind: None,
                    line_reversals: Vec::new(),
                    close_run_id: None,
                });
            }
            Ok(ids)
        };
    group.identities = identities(&group)?;
    let mut storno = group.clone();
    storno.id = JournalEntryId::generate();
    for entry in &mut storno.posting.entries {
        *entry = reverse_full_entry(entry, StornoMode::RedNegative)?;
    }
    storno.posting.entries[0].lines.pop();
    storno.identities = identities(&storno)?;
    for (id, original) in storno.identities.iter_mut().zip(&group.identities) {
        id.reversal = Some(Reversal {
            entry_id: original.id.clone(),
            line_numbers: (1..=u16::try_from(id.line_ids.len())?).collect(),
            scope: StornoScope::Full,
            mode: StornoMode::RedNegative,
        });
    }
    Ok([
        canonicalize_jcs_string(&group)?,
        canonicalize_jcs_string(&storno)?,
    ])
}
