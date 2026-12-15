//! Balanced-parenthesis `set_config('axioma.*', ..., true)` linter (`T13`).
use crate::LintHit;
fn skip_sq(b: &[u8], mut i: usize, ln: &mut u32) -> usize {
    while i < b.len() {
        *ln += u32::from(b[i] == b'\n');
        if b[i] == b'\'' && b.get(i + 1) != Some(&b'\'') {
            return i + 1;
        }
        i += 1 + usize::from(b[i] == b'\'');
    }
    i
}
pub(crate) fn scan_set_config_calls(rel: &str, base: u32, sql: &str, hits: &mut Vec<LintHit>) {
    let (b, mut i, mut ln) = (sql.as_bytes(), 0usize, base);
    while i < b.len() {
        let id = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let sc = !id
            && sql
                .get(i..i + 10)
                .is_some_and(|s| s.eq_ignore_ascii_case("set_config"));
        if b[i] == b'\n' {
            (ln, i) = (ln + 1, i + 1);
        } else if b[i] == b'-' && b.get(i + 1) == Some(&b'-') {
            i += b[i..]
                .iter()
                .position(|&c| c == b'\n')
                .unwrap_or(b.len() - i);
        } else if b[i] == b'\'' {
            i = skip_sq(b, i + 1, &mut ln);
        } else if !sc {
            i += 1;
        } else {
            let (cln, mut j) = (ln, i + 10);
            while b.get(j).is_some_and(u8::is_ascii_whitespace) {
                (ln, j) = (ln + u32::from(b[j] == b'\n'), j + 1);
            }
            if b.get(j) != Some(&b'(') {
                i = j;
                continue;
            }
            let (mut k, mut d, mut cur, mut args) = (j + 1, 1usize, j + 1, Vec::new());
            while k < b.len() && d > 0 {
                ln += u32::from(b[k] == b'\n');
                if b[k] == b'\'' {
                    k = skip_sq(b, k + 1, &mut ln);
                    continue;
                }
                d = d + usize::from(b[k] == b'(') - usize::from(b[k] == b')');
                if d == 0 || (b[k] == b',' && d == 1) {
                    args.push(sql[cur..k].trim());
                    cur = k + 1;
                }
                k += 1;
            }
            if let (Some(g), Some(loc)) = (args.first(), args.get(2)) {
                let (gl, ll) = (g.to_ascii_lowercase(), loc.to_ascii_lowercase());
                let bf =
                    matches!(ll.as_str(), "false" | "'f'" | "'false'") || ll.starts_with("false::");
                let m = if bf {
                    Some("set_config(..., false) leaks session GUC; pass is_local = true")
                } else if gl.starts_with("'axioma.") && ll != "true" {
                    Some("set_config('axioma.*', ..., is_local) requires literal true")
                } else {
                    None
                };
                if let Some(m) = m {
                    hits.push(LintHit {
                        line: cln,
                        relative_file: rel.into(),
                        rule_code: "T13".into(),
                        message: m.into(),
                    });
                }
            }
            i = k;
        }
    }
}
#[cfg(test)]
mod tests {
    use crate::pooler_tx_lint::*;
    #[test]
    fn pooler_lint_catches_non_local_axioma_set_config_and_inline_set() -> Result<(), String> {
        let sql = "SELECT set_config('axioma.org_id',$1,true);\nSELECT set_config('axioma.org_id',$1,false);\nSELECT set_config('axioma.tenant_id',coalesce($1,''),FALSE);\nSELECT set_config(\n'axioma.actor_id',\n$1,\n$2\n);\nSET LOCAL axioma.org_id='org_1';\nBEGIN; SET axioma.org_id='org_1';";
        let (mut h, mut fh) = (Vec::new(), Vec::new());
        let r = scan_sql_fragment_for_pooler_violations("t.sql", 1, sql, &mut h);
        r.map_err(|e| e.to_string())?;
        let ok = h.iter().map(|x| x.line).eq([2, 3, 4, 10]);
        assert!(ok && h.iter().all(|x| x.rule_code == "T13"));
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let s1 = "fn f(){connect_direct_migrator();PgConnection::connect_with();let _=\"DROP INDEX CONCURRENTLY\";let _=\"SELECT pg_try_advisory_lock(1)\";}";
        let s2 = "fn f(){let _=\"SELECT pg_try_advisory_lock(1)\";}";
        for (n, s) in [("ok.rs", s1), ("bad.rs", s2)] {
            let p = dir.path().join(n);
            std::fs::write(&p, s).map_err(|e| e.to_string())?;
            scan_file_for_pooler_tx(dir.path(), &p, &mut fh).map_err(|e| e.to_string())?;
        }
        assert_eq!(fh.len(), 1);
        Ok(())
    }
}
