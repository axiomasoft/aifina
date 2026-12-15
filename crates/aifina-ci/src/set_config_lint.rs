//! Balanced-parenthesis `set_config('axioma.*', ..., true)` linter (`T13`).

use crate::LintHit;

pub(crate) fn scan_set_config_calls(rel: &str, base: u32, sql: &str, hits: &mut Vec<LintHit>) {
    let (b, mut i, mut line, mut cmt, mut q) = (sql.as_bytes(), 0usize, base, false, false);
    while i < b.len() {
        let ch = b[i];
        if ch == b'\n' {
            (line, cmt, i) = (line + 1, false, i + 1);
            continue;
        }
        if cmt {
            i += 1;
            continue;
        }
        if q {
            let esc = ch == b'\'' && b.get(i + 1) == Some(&b'\'');
            q &= esc || ch != b'\'';
            i += 1 + usize::from(esc);
            continue;
        }
        if ch == b'-' && b.get(i + 1) == Some(&b'-') {
            (cmt, i) = (true, i + 2);
            continue;
        }
        if ch == b'\'' {
            (q, i) = (true, i + 1);
            continue;
        }
        let prev = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let hit = !prev
            && sql
                .get(i..i + 10)
                .is_some_and(|s| s.eq_ignore_ascii_case("set_config"));
        if !hit {
            i += 1;
            continue;
        }
        let (call_line, mut j) = (line, i + 10);
        while b.get(j).is_some_and(u8::is_ascii_whitespace) {
            line += u32::from(b[j] == b'\n');
            j += 1;
        }
        if b.get(j) != Some(&b'(') {
            i = j;
            continue;
        }
        let (mut k, mut d, mut sq, mut cur, mut args) = (j + 1, 1usize, false, j + 1, Vec::new());
        while k < b.len() && d > 0 {
            line += u32::from(b[k] == b'\n');
            if sq {
                let esc = b[k] == b'\'' && b.get(k + 1) == Some(&b'\'');
                sq &= esc || b[k] != b'\'';
                k += 1 + usize::from(esc);
                continue;
            }
            match b[k] {
                b'\'' => sq = true,
                b'(' => d += 1,
                b')' => {
                    d -= 1;
                    if d == 0 {
                        args.push(sql[cur..k].trim());
                    }
                }
                b',' if d == 1 => {
                    args.push(sql[cur..k].trim());
                    cur = k + 1;
                }
                _ => {}
            }
            k += 1;
        }
        if let (Some(g), Some(loc)) = (args.first(), args.get(2)) {
            let (gl, ll) = (g.to_ascii_lowercase(), loc.to_ascii_lowercase());
            let bad_f =
                matches!(ll.as_str(), "false" | "'f'" | "'false'") || ll.starts_with("false::");
            let msg = if bad_f {
                Some("set_config(..., false) leaks session GUC; pass is_local = true")
            } else if gl.starts_with("'axioma.") && ll != "true" {
                Some("set_config('axioma.*', ..., is_local) requires literal true")
            } else {
                None
            };
            if let Some(m) = msg {
                hits.push(LintHit {
                    line: call_line,
                    relative_file: rel.into(),
                    rule_code: "T13".into(),
                    message: m.into(),
                });
            }
        }
        i = k;
    }
}

#[cfg(test)]
mod tests {
    use crate::pooler_tx_lint::scan_sql_fragment_for_pooler_violations;
    #[test]
    fn pooler_lint_catches_non_local_axioma_set_config_and_inline_set() -> Result<(), String> {
        let sql = "SELECT set_config('axioma.org_id', $1, true);\nSELECT set_config('axioma.org_id', $1, false);\n\
                   SELECT set_config('axioma.tenant_id', coalesce($1, ''), FALSE);\nSELECT set_config(\n'axioma.actor_id',\n$1,\n$2\n);\n\
                   SET LOCAL axioma.org_id = 'org_1';\nBEGIN; SET axioma.org_id = 'org_1';";
        let mut hits = Vec::new();
        scan_sql_fragment_for_pooler_violations("t.sql", 1, sql, &mut hits)
            .map_err(|e| e.to_string())?;
        let lines: Vec<u32> = hits.iter().map(|h| h.line).collect();
        assert_eq!(lines, vec![2, 3, 4, 10]);
        assert!(hits.iter().all(|h| h.rule_code == "T13"));
        Ok(())
    }
}
