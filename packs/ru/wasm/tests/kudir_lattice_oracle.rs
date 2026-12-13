//! Deterministic seeded 1,000-lot KUDIR lattice integer oracle (zero floats).
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::dispatch_procedure;
use aifina_pack_ru_wasm::json::{JObj, as_obj, parse_json, req_minor_str, req_obj, req_str};
const CAT: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");
fn e(x: impl std::fmt::Debug) -> String {
    format!("{x:?}")
}
fn nxt(st: &mut u64, lo: i64, hi: i64) -> Result<i64, String> {
    *st = st.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let z = (*st ^ (*st >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let sp = u64::try_from(hi - lo + 1).map_err(e)?;
    Ok(lo + i64::try_from((z ^ (z >> 31)) % sp).map_err(e)?)
}
fn sh(a: i64, n: i64, d: i64) -> Result<i64, String> {
    i64::try_from((a as i128 * n as i128 + d as i128 / 2) / d as i128).map_err(e)
}
// `3`: [qty, sold, shortage, net, vat, paid, rec_net, rec_vat, credited_pb].
struct Sim(String, bool, bool, [i64; 9]);
impl Sim {
    fn oracle(&self) -> Result<(i64, i64, i64), String> {
        let [q, s, _, n, v, p, _, _, pb] = self.3;
        let g = n + v;
        if !self.1 || g == 0 {
            return Ok((0, 0, 0));
        }
        let pl = p as i128 * q as i128 <= s as i128 * g as i128;
        let (num, den) = if pl { (p, g) } else { (s, q) };
        if pb == 0 {
            return Ok((sh(n, num, den)?, sh(v, num, den)?, 0));
        }
        let bs = sh(v, s, q)?;
        let rv = sh(v, p, g)?.min(bs.saturating_sub(pb).max(0));
        Ok((sh(n, num, den)?, rv, pb.saturating_sub(bs).max(0)))
    }
    fn ps(&mut self, p: i64, s: i64) -> Result<(), String> {
        (self.3[5], self.3[1]) = (p, s);
        self.step(false, false)
    }
    fn step(&mut self, cut: bool, restore: bool) -> Result<(), String> {
        let mode = ["SEPARATE_KUDIR_LINE", "EXCLUDED_DEDUCTIBLE_22"][usize::from(self.2)];
        let [q0, s, sh0, n0, v0, p, rn, rv, pb] = self.3;
        let (q, n, v) = if self.1 { (q0, n0, v0) } else { (0, 0, 0) };
        let req = format!(
            r#"{{"catalog_attrs":{CAT},"rows":[{{"category":"GOODS_RESALE","root_cost_lot_id":"{}","event_date":"2026-10-22","is_received_in_stock":{},"qty_rec_micro":"{q}","sold_qty_cum_micro":"{s}","written_off_qty_micro":"{sh0}","cost_net":{{"minor":"{n}","currency":"RUB"}},"input_vat":{{"minor":"{v}","currency":"RUB"}},"paid_cum":{{"minor":"{p}","currency":"RUB"}},"recognized_net":{{"minor":"{rn}","currency":"RUB"}},"recognized_vat":{{"minor":"{rv}","currency":"RUB"}},"deducted_vat":{{"minor":"{pb}","currency":"RUB"}},"vat_kudir_mode":"{mode}","cut_to_full_credit":{cut},"restore_to_kudir_vat":{restore}}}]}}"#,
            self.0, self.1
        );
        let ((en, ev, ex), sep) = (self.oracle()?, !self.2);
        let ush = if self.1 { v0 - sh(v0, s + sh0, q0)? } else { 0 };
        let exp_r = if restore && !sep { ush.min(pb) } else { ex };
        for d in dispatch_procedure("RU_USN_KUDIR_LATTICE", &req).map_err(e)? {
            let m = parse_json(&d.metadata_json).map_err(e)?;
            let o: &JObj = as_obj(&m, "m").map_err(e)?;
            assert_eq!(req_str(o, "root_cost_lot_id").map_err(e)?, self.0);
            let cr = |o| req_minor_str(req_obj(o, "deducted_vat").map_err(e)?, "minor").map_err(e);
            match req_str(o, "category").map_err(e)? {
                "GOODS_COST_PP23" => self.3[6] += i64::from(d.sign) * d.base_minor,
                "INPUT_VAT_PP8" if sep => self.3[7] += i64::from(d.sign) * d.base_minor,
                c @ ("LOT_VAT_REGIME_CUT" | "LOT_VAT_REGIME_RESTORE") => {
                    let is_cut = c == "LOT_VAT_REGIME_CUT";
                    let c0 = ush.saturating_sub(ex).max(0);
                    let cap = v0.saturating_sub(ev + self.3[8]).max(0);
                    let exp = if is_cut { c0.min(cap) } else { exp_r };
                    let sgn = if is_cut { 1 } else { -1 };
                    assert_eq!((d.sign, d.tax_minor), (1, exp));
                    assert_eq!(
                        d.entry_kind,
                        if is_cut { "TAX_INPUT" } else { "TAX_OUTPUT" }
                    );
                    (self.3[8], self.2) = (self.3[8] + i64::from(sgn) * d.tax_minor, is_cut);
                    assert_eq!(cr(o)?, self.3[8]);
                }
                other => return Err(format!("unexpected {other}")),
            }
        }
        let [rn, rv, pb2] = [self.3[6], self.3[7], self.3[8]];
        assert!(rn == en && (!sep || rv == ev) && (!sep || cut || !self.1 || pb2 == pb - ex));
        assert!(rn >= 0 && rn <= n0 && rv >= 0 && pb2 >= 0 && rv + pb2 <= v0);
        Ok(())
    }
}
#[test]
fn partial_payment_cut_restore_and_post_restore_return_conserve_vat() -> Result<(), String> {
    let a = [10, 0, 0, 1000, 100, 0, 0, 0, 0];
    let mut s = Sim("tax_01J00000000000000000099999".into(), true, false, a);
    let mut go = |p, sold, f, exp: [i64; 3]| -> Result<(), String> {
        (s.3[5], s.3[1]) = (p, sold);
        s.step(f == 1, f == 2)?;
        assert_eq!([s.3[6], s.3[7], s.3[8]], exp);
        Ok(())
    };
    go(220, 2, 0, [200, 20, 0])?;
    go(220, 2, 1, [200, 20, 80])?;
    go(220, 5, 0, [200, 20, 80])?;
    go(220, 5, 2, [200, 20, 30])?;
    go(220, 2, 0, [200, 0, 20])?;
    go(220, 2, 0, [200, 0, 20])?;
    go(1100, 5, 0, [500, 30, 20])?;
    go(1100, 10, 0, [1000, 80, 20])?;
    go(1100, 0, 0, [0, 0, 0])?;
    go(1100, 0, 0, [0, 0, 0])?;
    go(1100, 10, 0, [1000, 100, 0])?;
    assert_eq!(s.3[7] + s.3[8], 100);
    Ok(())
}
#[test]
fn seeded_1000_lot_oracle_matches_closed_form_across_ties_ukd_returns_and_both_vat_cuts()
-> Result<(), String> {
    let mut r: u64 = 0x5553_4E5F_4B55_4449;
    for idx in 0..1_000u32 {
        let (q, n, v) = if idx < 50 {
            (2, 1_001 + i64::from(idx) * 2, 221 + i64::from(idx) * 2)
        } else {
            let n = nxt(&mut r, 101, 50_000_001)? | 1;
            (nxt(&mut r, 2, 500)?, n, sh(n, 22, 100)? | 1)
        };
        let id = format!("tax_01J000000000000000000{idx:05}");
        let mut s = Sim(id, false, false, [q, 0, 0, n, v, 0, 0, 0, 0]);
        let (p1, s1) = (nxt(&mut r, 1, n + v - 1)?, nxt(&mut r, 1, q - 1)?);
        for ev in [[0, 1, 2], [1, 0, 2], [2, 1, 0]][(idx % 3) as usize] {
            match ev {
                0 => s.1 = true,
                1 => s.3[5] = p1,
                _ => s.3[1] = s1,
            }
            s.step(false, false)?;
        }
        let g = s.3[3] + s.3[4];
        match idx % 5 {
            0 => {
                s.3[3] -= nxt(&mut r, 1, (s.3[3] / 5).max(1))?;
                s.3[4] -= nxt(&mut r, 1, (s.3[4] / 5).max(1))?;
                let g2 = s.3[3] + s.3[4];
                s.ps(s.3[5].min(g2), s.3[1])?;
                s.ps(g2, s.3[0])?;
            }
            1 => {
                s.ps(s.3[5], s.3[1] - nxt(&mut r, 1, s.3[1])?)?;
                s.3[2] = nxt(&mut r, 0, (s.3[0] - s.3[1]).min(3))?;
                s.ps(g, s.3[0] - s.3[2])?;
                let (en, ev, _) = s.oracle()?;
                assert_eq!((s.3[6], s.3[7]), (en, ev));
                continue;
            }
            2 | 3 => {
                if idx % 2 == 0 {
                    s.ps(g, s.3[1])?;
                }
                s.step(true, false)?;
                if idx % 5 == 2 {
                    let cv = s.3[7];
                    s.ps(g, s.3[0])?;
                    assert_eq!((s.3[6], s.3[7]), (s.3[3], cv));
                    continue;
                }
                s.ps(s.3[5], s.3[1] + (s.3[0] - s.3[1]) / 2)?;
                s.step(false, true)?;
                s.ps(s.3[5], s.3[1] - nxt(&mut r, 0, s.3[1])?)?;
                s.step(false, false)?;
                s.ps(g, s.3[0])?;
            }
            _ => {
                s.ps(s.3[5] + (g - s.3[5]) / 2, s.3[1])?;
                s.ps(s.3[5], s.3[1] + (s.3[0] - s.3[1]) / 2)?;
                s.ps(g, s.3[0])?;
            }
        }
        assert_eq!((s.3[6], s.3[7] + s.3[8]), (s.3[3], s.3[4]));
    }
    Ok(())
}
