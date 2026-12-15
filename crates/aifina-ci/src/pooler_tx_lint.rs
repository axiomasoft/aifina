//! `T13` Transaction Pooler Hygiene Lint (`pooler_tx_lint`).
//!
//! Enforces `specs/ddl/00-conventions-types-triggers-and-rls-templates.md` (`T13` for Yandex
//! Odyssey / PgBouncer transaction pooling):
//! - Bans session-level `SET <var>` (permits `SET LOCAL`, `ALTER ROLE ... SET`, `SECURITY DEFINER SET`,
//!   `UPDATE ... SET`).
//! - Bans `set_config(..., false)` (only transaction-local `set_config(..., true)` allowed).
//! - Bans bare `PREPARE` / `EXECUTE` session statements outside `DO $$` / DDL bootstrap.
//! - Bans `TEMP TABLE` / `TEMPORARY TABLE` without `ON COMMIT DROP`.
//! - Bans `LISTEN` / `NOTIFY` / `pg_notify(` on the transaction-pooled Data Plane.
//! - Bans session-level `pg_advisory_lock(` / `pg_try_advisory_lock(` (permits `*_xact_lock*`).

use std::path::Path;

use regex::Regex;
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, Lit};
use walkdir::WalkDir;

use crate::{CiError, LintHit, read_utf8_file, relative_slash_path, sort_hits};

struct SqlPatterns {
    session_set: Regex,
    inline_axioma_set: Regex,
    bare_prepare: Regex,
    bare_execute: Regex,
    temp_table: Regex,
    listen_notify: Regex,
    control_plane_function_body: Regex,
    advisory_session_lock: Regex,
}

impl SqlPatterns {
    fn compile() -> Result<Self, CiError> {
        let compile = |pat: &str| {
            Regex::new(pat).map_err(|e| CiError::Gate(format!("invalid pooler regex `{pat}`: {e}")))
        };
        Ok(Self {
            session_set: compile(
                r"(?i)^\s*SET\s+(?:SESSION\s+)?(LOCAL\b|CONSTRAINTS\b|TRANSACTION\b|(?:axioma\.[a-z_]+|statement_timeout|lock_timeout|search_path|timezone|time\s+zone|role|session\s+authorization)\b)",
            )?,
            inline_axioma_set: compile(r"(?i)(?:^|[;\s])SET\s+(?:SESSION\s+)?axioma\.[a-z_]+\b")?,
            bare_prepare: compile(r"(?i)^\s*PREPARE\s+[a-z_][a-z0-9_]*\b")?,
            bare_execute: compile(r"(?i)^\s*EXECUTE\s+[a-z_][a-z0-9_]*\s*(?:\(|;|$)")?,
            temp_table: compile(r"(?i)\bCREATE\s+(?:TEMP|TEMPORARY)\s+TABLE\b")?,
            listen_notify: compile(r"(?i)(?:^\s*(?:LISTEN|NOTIFY)\s+[a-z_]|\bpg_notify\s*\()")?,
            control_plane_function_body: compile(
                r"(?im)^[ \t]*CREATE\s+(?:OR\s+REPLACE\s+)?FUNCTION\s+aifina_cp\.\w+\s*\([^;$]*?\)[^;$]*?\bLANGUAGE\s+plpgsql\b[^;$]*?\bAS\s+(\$(?:[a-z_]\w*)?\$)",
            )?,
            advisory_session_lock: compile(r"(?i)\bpg_(?:try_)?advisory_lock(?:_shared)?\s*\(")?,
        })
    }
}

/// Scans an individual SQL snippet (either from a `.sql` file or Rust SQL literal) for `T13` violations.
pub fn scan_sql_fragment_for_pooler_violations(
    rel_path: &str,
    base_line: u32,
    sql_text: &str,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let patterns = SqlPatterns::compile()?;
    let lines: Vec<&str> = sql_text.split_inclusive('\n').collect();
    // The separate Control Plane PG publishes committed epoch changes to dedicated listeners.
    // Only the server-side publisher inside a delimited CP routine gets this exception.
    let mut cp_bodies = Vec::new();
    if rel_path.ends_with(".sql") && sql_text.to_ascii_lowercase().contains("pg_notify") {
        for header in patterns.control_plane_function_body.captures_iter(sql_text) {
            if let Some(delimiter) = header.get(1) {
                let start = delimiter.end();
                if let Some(end) = sql_text[start..].find(delimiter.as_str()) {
                    cp_bodies.push(start..start + end);
                }
            }
        }
    }

    let mut next_line_offset = 0;
    for (idx, raw_line) in lines.iter().enumerate() {
        let line_offset = next_line_offset;
        next_line_offset += raw_line.len();
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            continue;
        }
        // Strip inline `-- ...` SQL comments for code checks
        let line_no_comment = match raw_line.split_once("--") {
            Some((code, _)) => code,
            None => raw_line,
        };
        let line_num = base_line + u32::try_from(idx).unwrap_or(0);

        // Skip PL/pgSQL function-header `SECURITY DEFINER SET search_path = pg_catalog`
        let prev_is_func_attr = idx > 0
            && lines[..idx].iter().rev().take(4).any(|l| {
                let up = l.trim().to_ascii_uppercase();
                up.contains("SECURITY DEFINER")
                    || up.contains("SECURITY INVOKER")
                    || up.starts_with("LANGUAGE ")
                    || up.starts_with("CREATE OR REPLACE FUNCTION")
            });

        let mut session_set_reported = false;
        if !prev_is_func_attr && let Some(caps) = patterns.session_set.captures(line_no_comment) {
            let target = caps
                .get(1)
                .map(|m| m.as_str().to_ascii_lowercase())
                .unwrap_or_default();
            if target != "local" && target != "constraints" && target != "transaction" {
                session_set_reported = true;
                hits.push(LintHit {
                    line: line_num,
                    relative_file: rel_path.to_owned(),
                    rule_code: "T13".to_owned(),
                    message: "session-level SET is forbidden under transaction pooling; use SET LOCAL or set_config(..., true)".to_owned(),
                });
            }
        }
        let up = line_no_comment.to_ascii_uppercase();
        if !prev_is_func_attr
            && !session_set_reported
            && patterns.inline_axioma_set.is_match(line_no_comment)
            && !up.contains("ALTER ROLE ")
            && !up.contains("ALTER DATABASE ")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel_path.to_owned(),
                rule_code: "T13".to_owned(),
                message:
                    "session-level SET axioma.* forbidden; use SET LOCAL or set_config(..., true)"
                        .to_owned(),
            });
        }
        if patterns.bare_prepare.is_match(line_no_comment) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel_path.to_owned(),
                rule_code: "T13".to_owned(),
                message: "session-level PREPARE is forbidden under Odyssey transaction pooling"
                    .to_owned(),
            });
        }
        if patterns.bare_execute.is_match(line_no_comment) {
            let trimmed_upper = line_no_comment.trim().to_ascii_uppercase();
            // PL/pgSQL dynamic DDL `EXECUTE format(...)` or `EXECUTE '...'` inside functions/DO blocks
            // is not a prepared-statement `EXECUTE <stmt>` session leak.
            if !trimmed_upper.starts_with("EXECUTE FORMAT(")
                && !trimmed_upper.starts_with("EXECUTE FORMAT ")
                && !trimmed_upper.starts_with("EXECUTE '")
            {
                hits.push(LintHit {
                    line: line_num,
                    relative_file: rel_path.to_owned(),
                    rule_code: "T13".to_owned(),
                    message:
                        "session-level EXECUTE <stmt> is forbidden under Odyssey transaction pooling"
                            .to_owned(),
                });
            }
        }
        if patterns.temp_table.is_match(line_no_comment) {
            // Check current statement window up to ';' for ON COMMIT DROP
            let window_end = (idx + 6).min(lines.len());
            let stmt_window = lines[idx..window_end].join(" ");
            let up_to_semi = stmt_window
                .split(';')
                .next()
                .unwrap_or(&stmt_window)
                .to_ascii_uppercase();
            if !up_to_semi.contains("ON COMMIT DROP") {
                hits.push(LintHit {
                    line: line_num,
                    relative_file: rel_path.to_owned(),
                    rule_code: "T13".to_owned(),
                    message:
                        "TEMP/TEMPORARY TABLE must specify ON COMMIT DROP for transaction pooling"
                            .to_owned(),
                });
            }
        }
        let cp_publisher = trimmed
            .to_ascii_lowercase()
            .starts_with("perform pg_notify(")
            && cp_bodies.iter().any(|body| body.contains(&line_offset));
        if patterns.listen_notify.is_match(line_no_comment) && !cp_publisher {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel_path.to_owned(),
                rule_code: "T13".to_owned(),
                message: "LISTEN/NOTIFY/pg_notify is forbidden on pooled transaction connections"
                    .to_owned(),
            });
        }
        if patterns.advisory_session_lock.is_match(line_no_comment) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel_path.to_owned(),
                rule_code: "T13".to_owned(),
                message: "session-scoped pg_advisory_lock is forbidden; use pg_advisory_xact_lock[_shared]".to_owned(),
            });
        }
    }
    crate::set_config_lint::scan_set_config_calls(rel_path, base_line, sql_text, hits);
    sort_hits(hits);
    Ok(())
}

struct RustSqlLiteralVisitor<'a> {
    rel_path: &'a str,
    hits: &'a mut Vec<LintHit>,
    first_err: Option<CiError>,
    direct_migrator_concurrent_ddl: bool,
}

impl<'ast> Visit<'ast> for RustSqlLiteralVisitor<'_> {
    // `/// Prepare a worker` is `#[doc = "..."]` to syn; prose is not SQL (as in `rules`).
    fn visit_attribute(&mut self, _attr: &'ast Attribute) {}

    fn visit_expr(&mut self, expr: &'ast Expr) {
        if self.first_err.is_some() {
            return;
        }
        if let Expr::Lit(expr_lit) = expr
            && let Lit::Str(lit_str) = &expr_lit.lit
        {
            let s = lit_str.value();
            let upper = s.to_ascii_uppercase();
            if upper.contains("SET ")
                || upper.contains("SET_CONFIG")
                || upper.contains("PREPARE ")
                || upper.contains("EXECUTE ")
                || upper.contains("TEMP TABLE")
                || upper.contains("TEMPORARY TABLE")
                || upper.contains("LISTEN ")
                || upper.contains("NOTIFY ")
                || upper.contains("PG_NOTIFY")
                || upper.contains("PG_ADVISORY_LOCK")
                || upper.contains("PG_TRY_ADVISORY_LOCK")
            {
                let line = u32::try_from(lit_str.span().start().line).unwrap_or(1);
                let before = self.hits.len();
                if let Err(e) =
                    scan_sql_fragment_for_pooler_violations(self.rel_path, line, &s, self.hits)
                {
                    self.first_err = Some(e);
                    return;
                }
                if self.direct_migrator_concurrent_ddl && upper.contains("PG_TRY_ADVISORY_LOCK(") {
                    let tail = self.hits.split_off(before);
                    self.hits.extend(
                        tail.into_iter()
                            .filter(|h| !h.message.contains("pg_advisory_lock")),
                    );
                }
            }
        }
        visit::visit_expr(self, expr);
    }
}

/// Crates that only open local SQLite databases. `T13` guards connections behind the PG
/// transaction pooler; SQLite has no pooler, and `ON COMMIT DROP` is not SQLite syntax.
const SQLITE_ONLY_CRATES: [&str; 3] = [
    "crates/aifina-store-sqlite/",
    "crates/aifina-client-bridge/",
    "crates/aifina-libsqlite3-sys/",
];

/// Scans a single `.sql` or `.rs` file for `T13` transaction-pooling violations (fail-closed).
pub fn scan_file_for_pooler_tx(
    base_dir: &Path,
    path: &Path,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let rel = relative_slash_path(base_dir, path)?;
    if SQLITE_ONLY_CRATES.iter().any(|dir| rel.contains(dir)) {
        return Ok(());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext {
        "sql" => {
            let content = read_utf8_file(path)?;
            scan_sql_fragment_for_pooler_violations(&rel, 1, &content, hits)?;
        }
        "rs" => {
            let content = read_utf8_file(path)?;
            let parsed = syn::parse_file(&content).map_err(|e| CiError::AstParse {
                path: rel.clone(),
                detail: e.to_string(),
            })?;
            let direct_migrator_concurrent_ddl = content.contains("connect_direct_migrator")
                && content.contains("PgConnection::connect_with")
                && content.contains("INDEX CONCURRENTLY");
            let mut visitor = RustSqlLiteralVisitor {
                rel_path: &rel,
                hits,
                first_err: None,
                direct_migrator_concurrent_ddl,
            };
            visitor.visit_file(&parsed);
            if let Some(err) = visitor.first_err {
                return Err(err);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Runs `T13` `pooler_tx_lint` across all `.sql` and `.rs` files in `scan_root` (excluding
/// `tools/ci_canary_fixtures` unless `scan_root` itself is inside `ci_canary_fixtures`).
pub fn run_pooler_tx_lint(scan_root: &Path) -> Result<Vec<LintHit>, CiError> {
    let mut hits = Vec::new();
    let scanning_canary = scan_root
        .components()
        .any(|c| c.as_os_str() == "ci_canary_fixtures");

    let mut paths = Vec::new();
    for entry in WalkDir::new(scan_root).into_iter() {
        let entry = entry.map_err(|e| CiError::Gate(format!("walkdir error: {e}")))?;
        let p = entry.path();
        if entry.file_type().is_dir() {
            continue;
        }
        let s = p.to_string_lossy();
        if s.contains("/target/") || s.contains("/.git/") || s.contains("/node_modules/") {
            continue;
        }
        if !scanning_canary
            && (s.contains("/tools/ci_canary_fixtures/") || s.contains("/crates/aifina-ci/"))
        {
            continue;
        }
        if matches!(p.extension().and_then(|e| e.to_str()), Some("sql" | "rs")) {
            paths.push(p.to_path_buf());
        }
    }
    paths.sort();
    for path in paths {
        scan_file_for_pooler_tx(scan_root, &path, &mut hits)?;
    }
    sort_hits(&mut hits);
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::{scan_file_for_pooler_tx, scan_sql_fragment_for_pooler_violations};

    #[test]
    fn pooler_lint_skips_doc_comments_and_sqlite_only_crates() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let src =
            "/// Prepare a worker.\nfn f() -> &'static str { \"PREPARE stmt AS SELECT 1\" }\n";
        let mut hits = Vec::new();
        for rel in [
            "crates/aifina-api/src/w.rs",
            "crates/aifina-store-sqlite/src/w.rs",
        ] {
            let path = dir.path().join(rel);
            let parent = path.parent().ok_or("no parent")?;
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            std::fs::write(&path, src).map_err(|e| e.to_string())?;
            scan_file_for_pooler_tx(dir.path(), &path, &mut hits).map_err(|e| e.to_string())?;
        }
        let found: Vec<_> = hits
            .iter()
            .map(|h| (h.relative_file.as_str(), h.line))
            .collect();
        assert_eq!(found, [("crates/aifina-api/src/w.rs", 2)]);
        Ok(())
    }

    #[test]
    fn pooler_lint_allows_only_database_side_control_plane_publishers() -> Result<(), String> {
        let ddl = "CREATE FUNCTION aifina_cp.publish() RETURNS void LANGUAGE plpgsql AS $signal$
BEGIN
    PERFORM pg_notify('invalidate','{}');
    LISTEN channel_name;
END;
$signal$;
SELECT pg_notify('unexpected','{}');
CREATE FUNCTION public.publish() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('unexpected','{}');
END;
$$;";
        let mut hits = Vec::new();
        scan_sql_fragment_for_pooler_violations("control_plane.sql", 1, ddl, &mut hits)
            .map_err(|e| e.to_string())?;
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            [4, 7, 10]
        );
        hits.clear();
        scan_sql_fragment_for_pooler_violations("runtime.rs", 1, ddl, &mut hits)
            .map_err(|e| e.to_string())?;
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            [3, 4, 7, 10]
        );
        Ok(())
    }
}
