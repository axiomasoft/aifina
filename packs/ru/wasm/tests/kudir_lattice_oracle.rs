//! Deterministic seeded 1,000-lot KUDIR lattice integer oracle (zero floats).
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::dispatch_procedure;
use aifina_pack_ru_wasm::json::{JObj, as_obj, parse_json, req_minor_str, req_obj, req_str};

const CAT: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");
const SEED: u64 = 0x5553_4E5F_4B55_4449;
fn e(x: impl std::fmt::Debug) -> String {
    format!("{x:?}")
}
fn m_of(o: &JObj, k: &str) -> Result<i64, String> {
    req_minor_str(req_obj(o, k).map_err(e)?, "minor").map_err(e)
}
fn nxt(st: &mut u64, lo: i64, hi: i64) -> Result<i64, String> {
    *st = st.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let z = (*st ^ (*st >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let span = u64::try_from(hi - lo + 1).map_err(e)?;
    Ok(lo + i64::try_from((z ^ (z >> 31)) % span).map_err(e)?)
}
fn hu(n: i128, d: i128) -> Result<i64, String> {
    i64::try_from((n + d / 2) / d).map_err(e)
}
fn sh(a: i64, num: i64, den: i64) -> Result<i64, String> {
    if num == den {
        Ok(a)
    } else {
        hu(a as i128 * num as i128, den as i128)
    }
}
// `a`: [qty, sold, shortage, net, vat, paid, rec_net, rec_vat, credited_pb].
struct Sim {
    root: String,
    rec: bool,
    excl: bool,
    a: [i64; 9],
}
impl Sim {
    fn new(root: String, rec: bool, q: i64, n: i64, v: i64) -> Self {
        Self {
            root,
            rec,
            excl: false,
            a: [q, 0, 0, n, v, 0, 0, 0, 0],
        }
    }
    fn oracle(&self) -> Result<(i64, i64), String> {
        let [q, s, _, n, v, p, _, _, pb] = self.a;
        let g = n + v;
        if !self.rec || g == 0 {
            return Ok((0, 0));
        }
        let p_lim = p as i128 * q as i128 <= s as i128 * g as i128;
        let (num, den) = if p_lim { (p, g) } else { (s, q) };
        let rv = if pb == 0 {
            sh(v, num, den)?
        } else {
            sh(v, p, g)?.min(sh(v, s, q)?.saturating_sub(pb))
        };
        Ok((sh(n, num, den)?, rv))
    }
    fn ps(&mut self, p: i64, s: i64) -> Result<(), String> {
        (self.a[5], self.a[1]) = (p, s);
        self.step(false, false)
    }
    fn step(&mut self, cut: bool, restore: bool) -> Result<(), String> {
        let mode = if self.excl {
            "EXCLUDED_DEDUCTIBLE_22"
        } else {
            "SEPARATE_KUDIR_LINE"
        };
        let [q0, s, sh0, n0, v0, p, rn, rv, pb] = self.a;
        let (q, n, v) = if self.rec { (q0, n0, v0) } else { (0, 0, 0) };
        let req = format!(
            r#"{{"catalog_attrs":{CAT},"rows":[{{"category":"GOODS_RESALE","root_cost_lot_id":"{}","event_date":"2026-10-22","is_received_in_stock":{},"qty_rec_micro":"{q}","sold_qty_cum_micro":"{s}","written_off_qty_micro":"{sh0}","cost_net":{{"minor":"{n}","currency":"RUB"}},"input_vat":{{"minor":"{v}","currency":"RUB"}},"paid_cum":{{"minor":"{p}","currency":"RUB"}},"recognized_net":{{"minor":"{rn}","currency":"RUB"}},"recognized_vat":{{"minor":"{rv}","currency":"RUB"}},"credited_vat":{{"minor":"{pb}","currency":"RUB"}},"vat_kudir_mode":"{mode}","cut_to_full_credit":{cut},"restore_to_separate_kudir":{restore}}}]}}"#,
            self.root, self.rec
        );
        let ((en, ev), sep) = (self.oracle()?, !self.excl);
        let ush = if self.rec {
            sh(v0, q0 - s - sh0, q0)?
        } else {
            0
        };
        for d in dispatch_procedure("RU_USN_KUDIR_LATTICE", &req).map_err(e)? {
            let m = parse_json(&d.metadata_json).map_err(e)?;
            let o = as_obj(&m, "m").map_err(e)?;
            assert_eq!(req_str(o, "root_cost_lot_id").map_err(e)?, self.root);
            match req_str(o, "category").map_err(e)? {
                "GOODS_COST_PP23" => self.a[6] += i64::from(d.sign) * d.base_minor,
                "INPUT_VAT_PP8" => {
                    assert!(sep);
                    self.a[7] += i64::from(d.sign) * d.base_minor;
                }
                "LOT_VAT_REGIME_CUT" => {
                    let exp = ush.min(v0.saturating_sub(ev + self.a[8]));
                    assert_eq!((d.sign, d.tax_minor), (1, exp));
                    (self.a[8], self.excl) = (self.a[8] + d.tax_minor, true);
                    assert_eq!(m_of(o, "credited_vat")?, self.a[8]);
                }
                "LOT_VAT_REGIME_RESTORE" => {
                    assert_eq!((d.sign, d.tax_minor), (-1, ush.min(self.a[8])));
                    (self.a[8], self.excl) = (self.a[8] - d.tax_minor, false);
                    assert_eq!(m_of(o, "credited_vat")?, self.a[8]);
                }
                other => return Err(format!("unexpected {other}")),
            }
        }
        assert_eq!(self.a[6], en);
        if sep {
            assert_eq!(self.a[7], ev);
        }
        let [rn, rv, pb] = [self.a[6], self.a[7], self.a[8]];
        assert!(rn >= 0 && rn <= n0 && rv >= 0 && pb >= 0 && rv + pb <= v0);
        Ok(())
    }
}

#[test]
fn partial_payment_cut_and_restore_conserves_exact_input_vat() -> Result<(), String> {
    let mut s = Sim::new("tax_01J00000000000000000099999".into(), true, 10, 1000, 100);
    let steps = [
        (220, 2, 0, (200, 20, 0)),
        (220, 2, 1, (200, 20, 80)),
        (220, 5, 0, (200, 20, 80)),
        (220, 5, 2, (200, 20, 30)),
        (1100, 5, 0, (500, 20, 30)),
        (1100, 10, 0, (1000, 70, 30)),
    ];
    for (p, sold, f, exp) in steps {
        (s.a[5], s.a[1]) = (p, sold);
        s.step(f == 1, f == 2)?;
        assert_eq!((s.a[6], s.a[7], s.a[8]), exp);
    }
    assert_eq!(s.a[7] + s.a[8], 100);
    Ok(())
}

#[test]
fn seeded_1000_lot_oracle_matches_closed_form_across_ties_ukd_returns_and_both_vat_cuts()
-> Result<(), String> {
    let mut r = SEED;
    for idx in 0..1_000u32 {
        let (q, n, v) = if idx < 50 {
            (2, 1_001 + i64::from(idx) * 2, 221 + i64::from(idx) * 2)
        } else {
            let n = nxt(&mut r, 101, 50_000_001)? | 1;
            (nxt(&mut r, 2, 500)?, n, hu(n as i128 * 22, 100)? | 1)
        };
        let mut s = Sim::new(format!("tax_01J000000000000000000{idx:05}"), false, q, n, v);
        let (p1, s1) = (nxt(&mut r, 1, n + v - 1)?, nxt(&mut r, 1, q - 1)?);
        for ev in [[0, 1, 2], [1, 0, 2], [2, 1, 0]][(idx % 3) as usize] {
            match ev {
                0 => s.rec = true,
                1 => s.a[5] = p1,
                _ => s.a[1] = s1,
            }
            s.step(false, false)?;
        }
        let g = s.a[3] + s.a[4];
        match idx % 5 {
            0 => {
                s.a[3] -= nxt(&mut r, 1, (s.a[3] / 5).max(1))?;
                s.a[4] -= nxt(&mut r, 1, (s.a[4] / 5).max(1))?;
                let g2 = s.a[3] + s.a[4];
                s.ps(s.a[5].min(g2), s.a[1])?;
                s.ps(g2, s.a[0])?;
                assert_eq!((s.a[6], s.a[7]), (s.a[3], s.a[4]));
            }
            1 => {
                s.ps(s.a[5], s.a[1] - nxt(&mut r, 1, s.a[1])?)?;
                s.a[2] = nxt(&mut r, 0, (s.a[0] - s.a[1]).min(3))?;
                s.ps(g, s.a[0] - s.a[2])?;
                assert_eq!((s.a[6], s.a[7]), s.oracle()?);
            }
            2 => {
                if idx % 2 == 0 {
                    s.ps(g, s.a[1])?;
                }
                s.step(true, false)?;
                let cv = s.a[7];
                s.ps(g, s.a[0])?;
                assert_eq!((s.a[6], s.a[7]), (s.a[3], cv));
            }
            3 => {
                if idx % 2 == 0 {
                    s.ps(g, s.a[1])?;
                }
                s.step(true, false)?;
                if s.a[0] - s.a[1] >= 2 {
                    s.ps(s.a[5], s.a[1] + (s.a[0] - s.a[1]) / 2)?;
                }
                s.step(false, true)?;
                s.step(false, false)?;
                s.ps(g, s.a[0])?;
                assert_eq!((s.a[6], s.a[7] + s.a[8]), (s.a[3], s.a[4]));
            }
            _ => {
                s.ps(s.a[5] + (g - s.a[5]) / 2, s.a[1])?;
                s.ps(s.a[5], s.a[1] + (s.a[0] - s.a[1]) / 2)?;
                s.ps(g, s.a[0])?;
                assert_eq!((s.a[6], s.a[7]), (s.a[3], s.a[4]));
            }
        }
    }
    Ok(())
}
