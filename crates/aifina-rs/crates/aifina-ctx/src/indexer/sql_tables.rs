use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use super::{TableFact, read_utf8};
use crate::{CtxError, relative_slash_path};

/// Sources in declaration precedence order. PostgreSQL and SQLite ship the same
/// generated model, with any dialect-specific or example-only tables also discoverable.
pub(super) fn migration_files(repo_root: &Path) -> Result<Vec<PathBuf>, CtxError> {
    let mut files = Vec::new();
    for source in [
        "migrations/pg",
        "migrations/sqlite",
        "plan/examples/migrations",
    ] {
        let dir = repo_root.join(source);
        if dir.is_dir() {
            for entry in WalkDir::new(dir).sort_by_file_name() {
                let entry = entry.map_err(|e| CtxError::InvalidArgs(e.to_string()))?;
                if entry.file_type().is_file()
                    && entry.path().extension().is_some_and(|e| e == "sql")
                {
                    files.push(entry.into_path());
                }
            }
        }
    }
    Ok(files)
}

pub(super) fn collect(repo_root: &Path) -> Result<Vec<TableFact>, CtxError> {
    let mut tables = BTreeMap::new();
    for path in migration_files(repo_root)? {
        let file = relative_slash_path(repo_root, &path)?;
        let mut current = None;
        for (i, line) in read_utf8(&path)?.lines().enumerate() {
            let line = before_line_comment(line).trim().to_ascii_lowercase();
            let mut columns = line.as_str();
            if let Some(after) = line.strip_prefix("create table ") {
                let after = after.trim_start_matches("if not exists ");
                let (name, body) = after.split_once('(').unwrap_or((after, ""));
                let name = name.trim().trim_start_matches("public.").trim_matches('"');
                current = Some(TableFact {
                    name: name.to_owned(),
                    file: file.clone(),
                    line: u32::try_from(i + 1).unwrap_or(1),
                    tenant_scoped: false,
                });
                columns = body;
            }
            if let Some(table) = &mut current {
                table.tenant_scoped |= columns.split(',').any(|column| {
                    column
                        .split_ascii_whitespace()
                        .next()
                        .is_some_and(|word| word.trim_matches('"') == "org_id")
                });
                if line.ends_with(';')
                    && let Some(table) = current.take()
                {
                    tables.entry(table.name.clone()).or_insert(table);
                }
            }
        }
    }
    Ok(tables.into_values().collect())
}

fn before_line_comment(line: &str) -> &str {
    let mut quote = None;
    for (index, ch) in line.char_indices() {
        if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() {
            match ch {
                '\'' | '"' => quote = Some(ch),
                '-' if line[index..].starts_with("--") => return &line[..index],
                _ => {}
            }
        }
    }
    line
}
