//! Deterministic seeded 1,000-lot KUDIR lattice integer oracle (zero floats).
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::dispatch_procedure;
use aifina_pack_ru_wasm::json::{as_obj, parse_json, req_minor_str, req_obj, req_str};

const CAT: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");
const SEED: u64 = 0x5553_4E5F_4B55_4449;
fn e(x: impl std::fmt::Debug) -> String {
    format!("{x:?}")
}

struct Rng(u64);
impl Rng {
    fn r(&mut self, lo: i64, hi: i64) -> Result<i64, String> {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        let span = u64::try_from(hi - lo + 1).map_err(e)?;
        Ok(lo + i64::try_from((z ^ (z >> 31)) % span).map_err(e)?)
    }
}
fn hu(n: i128, d: i128) -> Result<i64, String> {
    i64::try_from((n + d / 2) / d).map_err(e)
}
fn oracle(rec: bool, q: i64, s: i64, net: i64, vat: i64, p: i64) -> Result<(i64, i64), String> {
    let g = net + vat;
    if !rec || g == 0 {
        return Ok((0, 0));
    }
    if p == g && s == q {
        return Ok((net, vat));
    }
    let (p1, q1, s1, g1) = (p as i128, q as i128, s as i128, g as i128);
    let (n, d) = if p1 * q1 <= s1 * g1 {
        (p1, g1)
    } else {
        (s1, q1)
    };
    Ok((hu(net as i128 * n, d)?, hu(vat as i128 * n, d)?))
}

#[derive(Default)]
struct Sim {
    root: String,
    rec: bool,
    excl: bool,
    q: i64,
    s: i64,
    sh: i64,
    n: i64,
    v: i64,
    p: i64,
    rn: i64,
    rv: i64,
    kv: i64,
    pb: i64,
}
impl Sim {
    fn go(&mut self) -> Result<(), String> {
        self.step(false, false)
    }
    fn ps(&mut self, p: i64, s: i64) -> Result<(), String> {
        (self.p, self.s) = (p, s);
        self.go()
    }
    fn step(&mut self, cut: bool, restore: bool) -> Result<(), String> {
        let mode = if self.excl {
            "EXCLUDED_DEDUCTIBLE_22"
        } else {
            "SEPARATE_KUDIR_LINE"
        };
        let (q, n, v) = if self.rec {
            (self.q, self.n, self.v)
        } else {
            (0, 0, 0)
        };
        let req = format!(
            r#"{{"catalog_attrs":{CAT},"rows":[{{"category":"GOODS_RESALE","root_cost_lot_id":"{}","event_date":"2026-10-22","is_received_in_stock":{},"qty_rec_micro":"{q}","sold_qty_cum_micro":"{}","written_off_qty_micro":"{}","cost_net":{{"minor":"{n}","currency":"RUB"}},"input_vat":{{"minor":"{v}","currency":"RUB"}},"paid_cum":{{"minor":"{}","currency":"RUB"}},"recognized_net":{{"minor":"{}","currency":"RUB"}},"recognized_vat":{{"minor":"{}","currency":"RUB"}},"vat_kudir_mode":"{mode}","cut_to_full_credit":{cut},"restore_to_separate_kudir":{restore}}}]}}"#,
            self.root, self.rec, self.s, self.sh, self.p, self.rn, self.rv
        );
        let (en, ev) = oracle(self.rec, self.q, self.s, self.n, self.v, self.p)?;
        let (sep, u) = (!self.excl, (self.q - self.s - self.sh) as i128);
        for d in dispatch_procedure("RU_USN_KUDIR_LATTICE", &req).map_err(e)? {
            let m = parse_json(&d.metadata_json).map_err(e)?;
            let o = as_obj(&m, "m").map_err(e)?;
            assert_eq!(req_str(o, "root_cost_lot_id").map_err(e)?, self.root);
            let ush = if self.rec {
                hu(self.v as i128 * u, self.q as i128)?
            } else {
                0
            };
            match req_str(o, "category").map_err(e)? {
                "GOODS_COST_PP23" => self.rn += i64::from(d.sign) * d.base_minor,
                "INPUT_VAT_PP8" => {
                    assert!(sep);
                    let x = i64::from(d.sign) * d.base_minor;
                    (self.rv, self.kv) = (self.rv + x, self.kv + x);
                }
                "LOT_VAT_REGIME_CUT" => {
                    assert_eq!((d.sign, d.tax_minor), (1, ush.min(self.v - ev)));
                    (self.pb, self.excl) = (self.pb + d.tax_minor, true);
                }
                "LOT_VAT_REGIME_RESTORE" => {
                    let exp = ush.min(self.v.saturating_sub(ev.max(self.rv)));
                    assert_eq!((d.sign, d.tax_minor), (-1, exp));
                    self.pb -= d.tax_minor;
                    self.rv = req_minor_str(req_obj(o, "recognized_vat").map_err(e)?, "minor")
                        .map_err(e)?;
                    self.excl = false;
                }
                other => return Err(format!("unexpected {other}")),
            }
        }
        assert_eq!(self.rn, en);
        if sep {
            assert_eq!(self.rv, ev);
        }
        assert!(
            self.rn >= 0 && self.rn <= self.n && self.rv >= 0 && self.rv <= self.v && self.pb >= 0
        );
        Ok(())
    }
}

#[test]
fn seeded_1000_lot_oracle_matches_closed_form_across_ties_ukd_returns_and_both_vat_cuts()
-> Result<(), String> {
    let mut rng = Rng(SEED);
    for idx in 0..1_000u32 {
        let (q, n, v) = if idx < 50 {
            (2, 1_001 + i64::from(idx) * 2, 221 + i64::from(idx) * 2)
        } else {
            let n = rng.r(101, 50_000_001)? | 1;
            (rng.r(2, 500)?, n, hu(n as i128 * 22, 100)? | 1)
        };
        let root = format!("tax_01J000000000000000000{idx:05}");
        let mut s = Sim {
            root,
            q,
            n,
            v,
            ..Sim::default()
        };
        let (p1, s1) = (rng.r(1, n + v - 1)?, rng.r(1, q - 1)?);
        for ev in [[0, 1, 2], [1, 0, 2], [2, 1, 0]][(idx % 3) as usize] {
            match ev {
                0 => s.rec = true,
                1 => s.p = p1,
                _ => s.s = s1,
            }
            s.go()?;
        }
        match idx % 5 {
            0 => {
                s.n -= rng.r(1, (s.n / 5).max(1))?;
                s.v -= rng.r(1, (s.v / 5).max(1))?;
                s.ps(s.p.min(s.n + s.v), s.s)?;
                s.ps(s.n + s.v, s.q)?;
                assert_eq!((s.rn, s.rv), (s.n, s.v));
            }
            1 => {
                s.ps(s.p, s.s - rng.r(1, s.s)?)?;
                s.sh = rng.r(0, (s.q - s.s).min(3))?;
                s.ps(s.n + s.v, s.q - s.sh)?;
                assert_eq!((s.rn, s.rv), oracle(true, s.q, s.s, s.n, s.v, s.p)?);
            }
            2 => {
                s.ps(s.n + s.v, s.s)?;
                s.step(true, false)?;
                let cv = s.rv;
                s.ps(s.p, s.q)?;
                assert_eq!((s.rn, s.rv, s.kv + s.pb), (s.n, cv, s.v));
            }
            3 => {
                s.ps(s.n + s.v, s.s)?;
                s.step(true, false)?;
                if s.q - s.s >= 2 {
                    s.ps(s.p, s.s + (s.q - s.s) / 2)?;
                }
                s.step(false, true)?;
                s.go()?;
                s.ps(s.p, s.q)?;
                assert_eq!((s.rn, s.kv + s.pb), (s.n, s.v));
            }
            _ => {
                let g = s.n + s.v;
                s.ps(s.p + (g - s.p) / 2, s.s)?;
                s.ps(s.p, s.s + (s.q - s.s) / 2)?;
                s.ps(g, s.q)?;
                assert_eq!((s.rn, s.rv), (s.n, s.v));
            }
        }
    }
    Ok(())
}
