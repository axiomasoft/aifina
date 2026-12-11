//! Current journal fixtures for tests which exercise storage constraints directly.
use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, QtyMicro,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::{
    application::rollup_projection_builder::analytic_slice,
    domain::{
        coa::{LegInput, LegSide},
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            sealed::{EntryIdentity, SealedGroup},
        },
    },
};
use std::fmt::Write;

/// One two-leg event on the specified account versions.
pub struct JournalFixture<'a> {
    org: &'a str,
    actor: &'a str,
    entry: &'a str,
    date: &'a str,
    debit: &'a str,
    credit: &'a str,
    /// Primary document linked to the sealed posting, when present.
    pub document: Option<aifina_core::DocumentId>,
    /// ISO currency of both legs and the posting group.
    pub currency: &'a str,
    /// Positive transaction and base amount in minor units per leg.
    pub amount: i64,
    /// Ledger header description.
    pub description: &'a str,
    /// Apply the payroll sensitivity classification to every emitted row.
    pub sensitive: bool,
    /// Emit identical statutory and management books using shared account versions.
    pub statutory: bool,
    /// Set only when testing the seal's balance check.
    pub credit_amount: Option<i64>,
    /// Set only when testing the header's self-seal constraint.
    pub borrowed_seal: Option<&'a str>,
}

/// Stages are exposed so a constraint test can stop at an unsealed header or line.
#[derive(Default)]
pub struct JournalSql {
    /// Sequence, posting group and journal headers.
    pub headers: String,
    /// Debit and credit rows for each emitted book.
    pub lines: String,
    /// Correspondences between each book's debit and credit lines.
    pub pairs: String,
    /// Final seals which validate the normalized rows against the snapshot.
    pub seals: String,
}

impl JournalSql {
    /// All statements in posting order, to be applied in a transaction.
    pub fn complete(self) -> String {
        [self.headers, self.lines, self.pairs, self.seals].concat()
    }
}

/// Cash account version installed by `cash_and_receivable_accounts`.
pub const CASH_VERSION: &str = "acv_01J00000000000000000000051";
/// Receivable account version installed by `cash_and_receivable_accounts`.
pub const RECEIVABLE_VERSION: &str = "acv_01J00000000000000000000062";

/// Two postable shared identities and their first account versions for storage fixtures.
pub fn cash_and_receivable_accounts(org: &str, currency: &str) -> String {
    let org = literal(org);
    let currency = literal(currency);
    format!("INSERT INTO fin_account (org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES
({org},'acc_01J00000000000000000000051',1000,'51','SHARED','active',{currency},'2026-01-01'),
({org},'acc_01J00000000000000000000062',1000,'62','SHARED','active_passive',{currency},'2026-01-01');
INSERT INTO fin_account_version (org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES
({org},'{CASH_VERSION}',1000,'acc_01J00000000000000000000051','51','balance','active',TRUE,'{{\"en\":\"Cash\"}}','/','2026-01-01',1000),
({org},'{RECEIVABLE_VERSION}',1000,'acc_01J00000000000000000000062','62','balance','active_passive',TRUE,'{{\"en\":\"Receivables\"}}','/','2026-01-01',1000);")
}

fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

impl<'a> JournalFixture<'a> {
    /// Construct a single-book management posting, retaining the supplied entry identity.
    pub fn new(
        org: &'a str,
        actor: &'a str,
        entry: &'a str,
        date: &'a str,
        debit: &'a str,
        credit: &'a str,
    ) -> Self {
        Self {
            org,
            actor,
            entry,
            date,
            debit,
            credit,
            document: None,
            currency: "RUB",
            amount: 10_000,
            description: "Journal fixture",
            sensitive: false,
            statutory: false,
            credit_amount: None,
            borrowed_seal: None,
        }
    }

    /// Generate one canonical snapshot and the corresponding portable SQL statements.
    pub fn sql(&self) -> Result<JournalSql, String> {
        self.build().map_err(|e| e.to_string())
    }

    /// Unsealed command payload for exercising the production posting pipeline.
    pub fn posting(&self) -> Result<PostingGroup, Box<dyn std::error::Error>> {
        Ok(self.snapshot()?.posting)
    }

    fn snapshot(&self) -> Result<SealedGroup, Box<dyn std::error::Error>> {
        let date = BusinessDate::parse(self.date)?;
        let currency = CurrencyCode::parse(self.currency)?;
        let debit = Money::new(self.amount, currency)?;
        let credit = Money::new(self.credit_amount.unwrap_or(self.amount), currency)?;
        let zero = Money::new(0, currency)?;
        let bridge = if self.statutory {
            ReconBridgeCode::Identical
        } else {
            ReconBridgeCode::ScopeMgmtOnly
        };
        let mut lines = Vec::new();
        for (version, side, amount) in [
            (self.debit, LegSide::Debit, debit),
            (self.credit, LegSide::Credit, credit),
        ] {
            lines.push(JournalLine {
                leg: LegInput {
                    account_version_id: PrefixedUlid::parse(version)?,
                    side,
                    amount,
                    base_amount: amount,
                    hot_slots: Default::default(),
                    extra_dims: Default::default(),
                },
                nu_amount: zero,
                qty_micro: QtyMicro(0),
                dimension_set_id: None,
                pbu18_origin: None,
                tax_diff_code: None,
                tax_calculation_id: None,
            });
        }
        let slices = lines
            .iter()
            .map(analytic_slice)
            .collect::<Result<Vec<_>, _>>()?;
        let mut entries = Vec::new();
        let mut identities = Vec::new();
        for &book_code in bridge.books() {
            let id = if identities.is_empty() {
                JournalEntryId::parse(self.entry)?
            } else {
                JournalEntryId::generate()
            };
            entries.push(JournalEntry {
                book_code,
                occurred_on: None,
                lines: lines.clone(),
                pairs: vec![JournalPair {
                    debit_line_no: 1,
                    credit_line_no: 2,
                    base_amount: debit,
                    nu_amount: zero,
                }],
            });
            identities.push(EntryIdentity {
                id,
                line_ids: vec![
                    PrefixedUlid::generate("jln")?,
                    PrefixedUlid::generate("jln")?,
                ],
                pair_ids: vec![PrefixedUlid::generate("jcp")?],
                analytic_slices: slices.clone(),
                reversal: None,
                entry_kind: None,
                line_reversals: Vec::new(),
                close_run_id: None,
            });
        }
        Ok(SealedGroup {
            id: JournalEntryId::generate(),
            reason: None,
            identities,
            force_sensitive: self.sensitive,
            posting: PostingGroup {
                document_id: self.document.clone(),
                economic_date: date,
                doc_signed_on: date,
                edo_received_on: None,
                occurred_on: date,
                tax_period_nu: None,
                vat_period: None,
                vat_sheet_kind: None,
                functional_currency: currency,
                recon_bridge_code: bridge,
                entries,
            },
        })
    }

    fn build(&self) -> Result<JournalSql, Box<dyn std::error::Error>> {
        let snapshot = self.snapshot()?;
        let group = &snapshot.id;
        let posting = &snapshot.posting;
        let initial_id = &snapshot.identities[0].id;
        let date = posting.occurred_on.to_string();
        let period = &date[..7];
        let bridge = posting.recon_bridge_code.as_str();
        let sensitive = snapshot.force_sensitive;
        let org = literal(self.org);
        let actor = literal(self.actor);
        let currency = literal(posting.functional_currency.as_str());
        let description = literal(self.description);
        let document = self
            .document
            .as_ref()
            .map_or_else(|| "NULL".into(), |d| literal(d.as_str()));
        let seq = format!("(SELECT committed_seq FROM fin_journal_sequence WHERE org_id={org})");
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let count = posting.entries.len();
        let digest = jcs_sha256_hex(posting)?;
        let emissions = literal(&canonicalize_jcs_string(posting.recon_bridge_code.books())?);
        let payload = literal(&canonicalize_jcs_string(&snapshot)?);
        let mut sql = JournalSql::default();
        writeln!(sql.headers,"INSERT INTO fin_journal_sequence (org_id,committed_seq) VALUES ({org},1) ON CONFLICT (org_id) DO UPDATE SET committed_seq=fin_journal_sequence.committed_seq+1;
INSERT INTO fin_posting_group (id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry)
VALUES ('{group}',{org},{timestamp},'{initial_id}',{seq},'{date}',{payload},'{bridge}',{sensitive});")?;
        for (entry, keys) in posting.entries.iter().zip(&snapshot.identities) {
            let book = entry.book_code;
            let id = &keys.id;
            let seal = literal(self.borrowed_seal.unwrap_or(id.as_str()));
            writeln!(sql.headers,"INSERT INTO fin_journal_entry (id,org_id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id,recon_bridge_code,economic_date,doc_signed_on,sequence,group_count,request_hash,exact_emissions,idempotency_key,is_sensitive_entry)
VALUES ('{id}',{org},{timestamp},{seal},{document},'{book}','{date}','{period}',{timestamp},{description},'regular',FALSE,{actor},{currency},'{group}','{bridge}','{date}','{date}',{seq},{count},'{digest}',{emissions},'{group}',{sensitive});")?;
            for (index, line) in entry.lines.iter().enumerate() {
                let number = index + 1;
                let side = match line.leg.side {
                    LegSide::Debit => "debit",
                    LegSide::Credit => "credit",
                };
                let version = literal(line.leg.account_version_id.as_str());
                let amount = line.leg.amount.minor;
                let slice = &keys.analytic_slices[index];
                let line_id = &keys.line_ids[index];
                writeln!(sql.lines, "INSERT INTO fin_journal_line (id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,nu_amount_minor,recon_bridge_code,is_red_storno,is_sensitive_entry,analytic_slice_blake3)
VALUES ('{line_id}',{org},{timestamp},'{id}','{book}',{number},'{side}',{version},{amount},{currency},{amount},0,0,'{bridge}',FALSE,{sensitive},'{slice}');")?;
            }
            let pair = &keys.pair_ids[0];
            let debit = entry.pairs[0].base_amount.minor;
            let debit_ver = literal(entry.lines[0].leg.account_version_id.as_str());
            let credit_ver = literal(entry.lines[1].leg.account_version_id.as_str());
            writeln!(sql.pairs, "INSERT INTO fin_journal_corr_pair (id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry)
VALUES ('{pair}',{org},'{id}','{book}',1,2,{debit_ver},{credit_ver},{debit},0,{sensitive});")?;
            writeln!(
                sql.seals,
                "INSERT INTO fin_entry_seal (org_id,entry_id,sealed_at,sealed_by) VALUES ({org},'{id}',{timestamp},{actor});"
            )?;
        }
        Ok(sql)
    }
}
