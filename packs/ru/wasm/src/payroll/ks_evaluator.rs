//! Deterministic `O(N)` `KsRuleAst` evaluator (`RU_PAYROLL_KS_EVAL`, pure `no_std`, zero floats).

use super::*;
use crate::math::parse_i64_str;
use alloc::collections::{BTreeMap, BTreeSet};
use core::cmp::Ordering::{Equal, Greater, Less};

const MAX_DEPTH: usize = 32;
static EMPTY: JObj = BTreeMap::new();

#[derive(Debug, Clone, PartialEq, Eq)]
enum Val {
    Minor(i128),
    Str(String),
}
type Scope<'a> = (Option<&'a JObj>, Option<&'a [&'a JObj]>);

struct EvalCtx<'a> {
    cells: &'a JObj,
    collections: &'a JObj,
    peers: &'a JObj,
    docflows: BTreeSet<(String, String, String)>,
}

fn as_minor(v: &Val) -> Result<i128, PackErr> {
    match v {
        Val::Minor(n) => Ok(*n),
        Val::Str(s) => Ok(i128::from(parse_i64_str(s)?)),
    }
}

fn get_val(map: &JObj, key: &str) -> Result<Val, PackErr> {
    match map.get(key).ok_or_else(|| PackErr::invalid(key))? {
        JVal::Int(n) => Ok(Val::Minor(i128::from(*n))),
        JVal::Str(s) => Ok(Val::Str(s.clone())),
        JVal::Object(m) if req_str(m, "currency")?.len() == 3 => {
            Ok(Val::Minor(i128::from(req_minor_str(m, "minor")?)))
        }
        _ => Err(PackErr::invalid("unsupported KsRuleAst value")),
    }
}

fn key_str(row: &JObj, field: &str) -> Result<String, PackErr> {
    match row.get(field) {
        Some(JVal::Str(s)) => Ok(s.clone()),
        Some(JVal::Int(n)) => Ok(format!("{n}")),
        _ => Err(PackErr::invalid(field)),
    }
}

fn str_in(arr: &[JVal], target: &str) -> bool {
    arr.iter().any(|x| matches!(x, JVal::Str(s) if s == target))
}

fn sum_field<'a>(mut rows: impl Iterator<Item = &'a JObj>, field: &str) -> Result<i128, PackErr> {
    rows.try_fold(0i128, |acc, r| {
        acc.checked_add(as_minor(&get_val(r, field)?)?)
            .ok_or_else(|| PackErr::invalid("sum overflow"))
    })
}

impl<'a> EvalCtx<'a> {
    fn new(root: &'a JObj) -> Result<Self, PackErr> {
        let mut docflows = BTreeSet::new();
        if let Some(JVal::Array(arr)) = root.get("docflows") {
            for item in arr {
                let d = as_obj(item, "docflow")?;
                docflows.insert((
                    req_str(d, "knd")?.into(),
                    req_str(d, "period_key")?.into(),
                    req_str(d, "state")?.into(),
                ));
            }
        }
        let sec = |k| root.get(k).map_or(Ok(&EMPTY), |v| as_obj(v, k));
        Ok(Self {
            cells: sec("cells")?,
            collections: sec("collections")?,
            peers: sec("peers")?,
            docflows,
        })
    }

    fn varg(&self, e: &JObj, k: &str, sc: Scope<'a>, d: usize) -> Result<Val, PackErr> {
        self.eval_val(req_obj(e, k)?, sc, d + 1)
    }

    fn marg(&self, e: &JObj, k: &str, sc: Scope<'a>, d: usize) -> Result<i128, PackErr> {
        as_minor(&self.varg(e, k, sc, d)?)
    }

    fn sarg(&self, e: &JObj, k: &str, sc: Scope<'a>, d: usize) -> Result<String, PackErr> {
        match self.varg(e, k, sc, d)? {
            Val::Str(s) => Ok(s),
            Val::Minor(_) => Err(PackErr::invalid("expected string")),
        }
    }

    fn eval_val(&self, e: &JObj, sc: Scope<'a>, d: usize) -> Result<Val, PackErr> {
        if d > MAX_DEPTH {
            return Err(PackErr::invalid("KsRuleAst depth exceeded"));
        }
        let op = req_str(e, "op")?;
        let m = match op {
            "const_minor" => i128::from(req_minor_str(e, "value")?),
            "const_str" => return Ok(Val::Str(req_str(e, "value")?.into())),
            "add" | "sub" => {
                let (l, r) = (self.marg(e, "left", sc, d)?, self.marg(e, "right", sc, d)?);
                let out = if op == "add" {
                    l.checked_add(r)
                } else {
                    l.checked_sub(r)
                };
                out.ok_or_else(|| PackErr::invalid("arith overflow"))?
            }
            "mul_ratio" => {
                let num = i128::from(req_i64(e, "num")?);
                let den = i128::from(req_i64(e, "den")?);
                let p = self
                    .marg(e, "arg", sc, d)?
                    .checked_mul(num)
                    .ok_or_else(|| PackErr::invalid("mul"))?;
                div_rounded_i128(p, den, parse_rounding_mode(req_str(e, "rounding")?)?)?
            }
            "abs" => self
                .marg(e, "arg", sc, d)?
                .checked_abs()
                .ok_or_else(|| PackErr::invalid("abs"))?,
            "cell" => {
                return get_val(
                    req_obj(self.cells, req_str(e, "section")?)?,
                    req_str(e, "line")?,
                );
            }
            "row_field" => {
                return get_val(
                    sc.0.ok_or_else(|| PackErr::invalid("row_field"))?,
                    req_str(e, "field")?,
                );
            }
            "group_sum" => {
                let g = sc.1.ok_or_else(|| PackErr::invalid("group_sum"))?;
                sum_field(g.iter().copied(), req_str(e, "field")?)?
            }
            "sum_rows" => {
                let mut rows = Vec::new();
                for it in req_arr(self.collections, req_str(e, "collection")?)? {
                    let r = as_obj(it, "row")?;
                    let keep = [("whereKvoIn", "kvoCode"), ("whereRateCodeIn", "rateCode")]
                        .into_iter()
                        .try_fold(true, |ok, (fk, f)| match e.get(fk) {
                            Some(JVal::Array(a)) if ok => Ok(str_in(a, &key_str(r, f)?)),
                            _ => Ok(ok),
                        })?;
                    if keep {
                        rows.push(r);
                    }
                }
                sum_field(rows.into_iter(), req_str(e, "field")?)?
            }
            "peer_cell" => {
                let pk = self.sarg(e, "periodKeyExpr", sc, d)?;
                let p = req_obj(req_obj(self.peers, req_str(e, "knd")?)?, &pk)?;
                return get_val(req_obj(p, req_str(e, "section")?)?, req_str(e, "line")?);
            }
            other => return Err(PackErr::invalid(format!("unknown value op `{other}`"))),
        };
        Ok(Val::Minor(m))
    }

    fn eval_bool(&self, e: &JObj, sc: Scope<'a>, d: usize) -> Result<bool, PackErr> {
        if d > MAX_DEPTH {
            return Err(PackErr::invalid("KsRuleAst depth exceeded"));
        }
        match req_str(e, "op")? {
            "const_bool" => req_bool(e, "value"),
            "not" => Ok(!self.eval_bool(req_obj(e, "arg")?, sc, d + 1)?),
            op @ ("and" | "or") => {
                let want = op == "or";
                for arg in req_arr(e, "args")? {
                    if self.eval_bool(as_obj(arg, "arg")?, sc, d + 1)? == want {
                        return Ok(want);
                    }
                }
                Ok(!want)
            }
            op @ ("eq" | "ne" | "lt" | "le" | "gt" | "ge") => {
                let (l, r) = (self.varg(e, "left", sc, d)?, self.varg(e, "right", sc, d)?);
                if matches!(op, "eq" | "ne") {
                    let eq = match (&l, &r) {
                        (Val::Minor(a), Val::Minor(b)) => a == b,
                        (Val::Str(a), Val::Str(b)) => a == b,
                        _ => as_minor(&l)? == as_minor(&r)?,
                    };
                    return Ok((op == "eq") == eq);
                }
                let ord = as_minor(&l)?.cmp(&as_minor(&r)?);
                Ok(matches!(
                    (op, ord),
                    ("lt", Less) | ("le", Less | Equal) | ("gt", Greater) | ("ge", Greater | Equal)
                ))
            }
            "in_set" => Ok(str_in(req_arr(e, "values")?, &self.sarg(e, "expr", sc, d)?)),
            "docflow_exists" => {
                let (knd, pk) = (req_str(e, "knd")?, self.sarg(e, "periodKeyExpr", sc, d)?);
                let mut found = false;
                for st in req_arr(e, "states")? {
                    let JVal::Str(s) = st else {
                        return Err(PackErr::invalid("bad state"));
                    };
                    found |= self.docflows.contains(&(knd.into(), pk.clone(), s.clone()));
                }
                Ok(found)
            }
            "for_each_row" => {
                let (pred, assert) = (req_obj(e, "where")?, req_obj(e, "assert")?);
                for it in req_arr(self.collections, req_str(e, "collection")?)? {
                    let sub = (Some(as_obj(it, "row")?), sc.1);
                    if self.eval_bool(pred, sub, d + 1)? && !self.eval_bool(assert, sub, d + 1)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            "for_each_group" => {
                let (keys, assert) = (req_arr(e, "groupBy")?, req_obj(e, "assert")?);
                let mut groups: BTreeMap<Vec<String>, Vec<&'a JObj>> = BTreeMap::new();
                for it in req_arr(self.collections, req_str(e, "collection")?)? {
                    let r = as_obj(it, "row")?;
                    let gk: Result<Vec<String>, PackErr> = keys
                        .iter()
                        .map(|k| match k {
                            JVal::Str(f) => key_str(r, f),
                            _ => Err(PackErr::invalid("bad groupBy")),
                        })
                        .collect();
                    groups.entry(gk?).or_default().push(r);
                }
                groups.values().try_fold(true, |ok, g| {
                    Ok(ok && self.eval_bool(assert, (None, Some(g.as_slice())), d + 1)?)
                })
            }
            other => Err(PackErr::invalid(format!("unknown bool op `{other}`"))),
        }
    }
}

pub(crate) fn run(snapshot: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let val = parse_json(snapshot)?;
    let root = as_obj(&val, "ks_eval_snapshot")?;
    let knd = req_str(root, "form_knd")?;
    let ctx = EvalCtx::new(root)?;
    let (mut out, mut eval_n, mut crit_n, mut warn_n) = (Vec::new(), 0i64, 0i64, 0i64);
    for rv in req_arr(root, "rules")? {
        let r = as_obj(rv, "ks_rule")?;
        if !ctx.eval_bool(req_obj(r, "when")?, (None, None), 0)? {
            continue;
        }
        eval_n += 1;
        if !ctx.eval_bool(req_obj(r, "assert")?, (None, None), 0)? {
            let (id, sev) = (req_str(r, "ksId")?, req_str(r, "severity")?);
            let crit = sev == "critical_refusal";
            crit_n += i64::from(crit);
            warn_n += i64::from(!crit);
            let meta = jcs_obj(&[
                ("form_knd", string(knd)),
                ("ks_id", string(id)),
                ("message_ru", string(req_str(r, "messageRu")?)),
                ("norm_ref", string(req_str(r, "normRef")?)),
                ("severity", string(sev)),
            ]);
            out.push(DeltaOut {
                entry_kind: "KS_FINDING".into(),
                sign: -1,
                base_minor: 0,
                tax_minor: i64::from(crit),
                gl_account_code: None,
                tags: alloc::vec![(id.into(), -1)],
                metadata_json: meta,
            });
        }
    }
    out.push(DeltaOut {
        entry_kind: "KS_SUMMARY".into(),
        sign: 1,
        base_minor: eval_n,
        tax_minor: crit_n,
        gl_account_code: None,
        tags: alloc::vec![(knd.into(), 1)],
        metadata_json: jcs_obj(&[
            ("critical_refusals", JVal::Int(crit_n)),
            ("evaluated", JVal::Int(eval_n)),
            ("form_knd", string(knd)),
            ("warnings", JVal::Int(warn_n)),
        ]),
    });
    Ok(out)
}
