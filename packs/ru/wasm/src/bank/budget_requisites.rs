//! Compose budget fields from authenticated, account-bound directory entries.
use super::{
    bic_key_515::{digits, valid_correspondent_account, valid_inn, valid_uin},
    order_58n_builder::{BudgetPaymentOrder, PaymentHeader},
    order_58n_loader::{PaymentRules, TreasuryPayee},
};
use crate::{
    json::{JObj, as_obj, opt_str, req_arr, req_obj, req_str},
    math::PackErr,
    osno::parse_iso_date,
};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

/// Variable inputs. The caller cannot supply a replacement directory entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Instruction<'a> {
    /// Unified payment on the payer's own behalf.
    Enp,
    /// Actual payer's INN, KPP and name.
    ThirdParty(&'a str, &'a str, &'a str),
    /// Regional accident insurance.
    SocialFund,
    /// Explicit accrual identifier and purpose.
    Other(&'a str, &'a str),
    /// Accrual identifier, income code, withheld minor units and unprefixed purpose.
    Garnishment(&'a str, &'a str, i64, &'a str),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Profile {
    kind: String,
    account: String,
    bic: String,
    from: String,
    to: String,
    kpp: String,
    municipality: String,
    kbk: String,
    status: String,
    recipient: TreasuryPayee,
    registration: Option<String>,
    primary_court: Option<String>,
}

pub(super) fn payee(obj: &JObj) -> Result<TreasuryPayee, PackErr> {
    let get = |key| req_str(obj, key).map(String::from);
    let p = TreasuryPayee {
        account: get("account")?,
        bic: get("bic")?,
        bank_account: get("bank_account")?,
        inn: get("inn")?,
        kpp: get("kpp")?,
        name: get("name")?,
    };
    if obj.len() != 6
        || !valid_correspondent_account(&p.bic, &p.bank_account)
        || !digits(&p.account, 20)
        || !matches!(&p.account[..3], "031" | "032")
        || &p.account[5..8] != "643"
        || !valid_inn(&p.inn)
        || !digits(&p.kpp, 9)
        || p.kpp == "000000000"
        || p.name.trim().is_empty()
    {
        return Err(PackErr::invalid("invalid treasury directory entry"));
    }
    Ok(p)
}

pub(super) fn profiles(root: &JObj) -> Result<Vec<Profile>, PackErr> {
    if !root.contains_key("profiles") {
        return Ok(Vec::new());
    }
    req_arr(root, "profiles")?
        .iter()
        .map(|value| {
            let obj = as_obj(value, "profile")?;
            let get = |key| req_str(obj, key).map(String::from);
            let inn = req_str(obj, "payerInn")?;
            let p = Profile {
                kind: get("kind")?,
                account: get("account")?,
                bic: get("bic")?,
                from: get("validFrom")?,
                to: get("validTo")?,
                kpp: get("payerKpp")?,
                municipality: get("municipality")?,
                kbk: get("kbk")?,
                status: get("status")?,
                recipient: payee(req_obj(obj, "recipient")?)?,
                registration: opt_str(obj, "registration")?.map(String::from),
                primary_court: opt_str(obj, "primaryCourtOrderId")?.map(String::from),
            };
            parse_iso_date(&p.from)?;
            parse_iso_date(&p.to)?;
            if obj.len()
                != 11
                    + usize::from(p.registration.is_some())
                    + usize::from(p.primary_court.is_some())
                || p.to <= p.from
                || !valid_inn(inn)
                || !(if inn.len() == 12 {
                    p.kpp == "0"
                } else {
                    digits(&p.kpp, 9) && p.kpp != "000000000"
                })
                || !digits(&p.municipality, 8)
                || p.municipality == "00000000"
                || !digits(&p.kbk, 20)
                || p.kbk.bytes().all(|b| b == b'0')
                || !matches!(p.status.as_str(), "01" | "08" | "19")
                || !matches!(
                    p.kind.as_str(),
                    "BUDGET_SFR_TRAUMA_6911" | "BUDGET_OTHER_UIN" | "FSSP_GARNISHMENT"
                )
                || (p.kind == "BUDGET_SFR_TRAUMA_6911") != p.registration.is_some()
                || p.registration.as_deref().is_some_and(|s| {
                    s.is_empty() || !digits(s, s.len()) || p.primary_court.is_some()
                })
            {
                return Err(PackErr::invalid("invalid budget profile"));
            }
            Ok(p)
        })
        .collect()
}

impl PaymentRules {
    /// Build all controlled fields, applying the purpose limit after prefix assembly.
    pub fn build_budget(
        &self,
        header: PaymentHeader,
        request: Instruction<'_>,
    ) -> Result<BudgetPaymentOrder, PackErr> {
        use Instruction::*;
        let mut d = self.build_enp(header)?;
        let (kind, uin, body) = match request {
            Enp => return Ok(d),
            ThirdParty(inn, kpp, name) => {
                if !valid_inn(inn)
                    || kpp != "0"
                    || name.trim().is_empty()
                    || name.trim() != name
                    || name.contains("//")
                    || name.chars().count() > 160
                {
                    return Err(PackErr::invalid("invalid actual payer"));
                }
                d.kind = "BUDGET_THIRD_PARTY_ENP".into();
                d.purpose = format!("{inn}//0//{name} // {}", self.enp.fields.purpose);
                if self.withheld_amount(&d.purpose)?.is_some() {
                    return Err(PackErr::invalid("unexpected withholding"));
                }
                d.fields.purpose.clone_from(&d.purpose);
                return Ok(d);
            }
            SocialFund => ("BUDGET_SFR_TRAUMA_6911", "0", ""),
            Other(uin, body) => ("BUDGET_OTHER_UIN", uin, body),
            Garnishment(uin, _, _, body) => ("FSSP_GARNISHMENT", uin, body),
        };
        let mut choices = self.profiles.iter().filter(|p| {
            p.kind == kind
                && p.account == d.payer_account20
                && p.bic == d.payer_bic
                && p.from <= d.document_date_iso
                && d.document_date_iso < p.to
        });
        let p = choices
            .next()
            .ok_or_else(|| PackErr::invalid("missing active budget profile"))?;
        if choices.next().is_some()
            || self.deprecated_payee_kpps.contains(&p.recipient.kpp)
            || !valid_uin(uin)
            || (uin == "0"
                && p.registration.is_none()
                && p.primary_court.as_deref() != Some(&d.order_id))
        {
            return Err(PackErr::invalid(
                "ambiguous profile or invalid accrual identifier",
            ));
        }
        let purpose = if let Some(reference) = &p.registration {
            if !self.is_sfr_payment(&p.kbk, &p.status)
                || p.recipient.account == self.enp.ufk.account
            {
                return Err(PackErr::invalid("missing regional destination"));
            }
            reference.to_string()
        } else {
            if self.withheld_amount(body)?.is_some() {
                return Err(PackErr::invalid("unexpected withholding"));
            }
            if let Garnishment(_, code, minor, _) = request {
                if !matches!(code, "1" | "3" | "5") {
                    return Err(PackErr::invalid("invalid income code"));
                }
                format!("{}{body}", self.vzs(minor, &d.currency)?)
            } else {
                body.to_string()
            }
        };
        self.withheld_amount(&purpose)?;
        d.kind = kind.into();
        d.purpose = purpose;
        d.fields.purpose.clone_from(&d.purpose);
        d.fields.status.clone_from(&p.status);
        d.fields.kbk.clone_from(&p.kbk);
        d.fields.payer_kpp.clone_from(&p.kpp);
        d.fields.municipality.clone_from(&p.municipality);
        d.fields.uin = uin.into();
        d.payee_account20.clone_from(&p.recipient.account);
        d.payee_bik9.clone_from(&p.recipient.bic);
        d.payee_bank_account.clone_from(&p.recipient.bank_account);
        d.payee_name.clone_from(&p.recipient.name);
        d.payee_inn.clone_from(&p.recipient.inn);
        d.payee_kpp.clone_from(&p.recipient.kpp);
        Ok(d)
    }
}
