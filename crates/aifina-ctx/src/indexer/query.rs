use super::*;

/// Count each canonical array element once. Re-encoding every growing prefix
/// made both queries quadratic in the number of returned symbols.
fn bounded_response<T: Serialize>(
    mut header: serde_json::Value,
    field: &str,
    items: Vec<T>,
    limit: usize,
) -> Result<String, CtxError> {
    let encode = |value: &serde_json::Value| {
        canonicalize_jcs_string(value).map_err(|e| CtxError::Json(e.to_string()))
    };
    header[field] = serde_json::json!([]);
    let mut size = encode(&header)?.len();
    let mut kept = Vec::new();
    for item in items {
        let item = serde_json::to_value(item).map_err(|e| CtxError::Json(e.to_string()))?;
        size += encode(&item)?.len() + usize::from(!kept.is_empty());
        if size > limit {
            break;
        }
        kept.push(item);
    }
    header[field] = serde_json::Value::Array(kept);
    let out = encode(&header)?;
    if out.len() > limit {
        return Err(CtxError::InvalidArgs(format!(
            "{field} response exceeded {limit} bytes"
        )));
    }
    Ok(out)
}

/// `L1` Progressive Locate (`<= 2560` bytes): finds matching crates, public symbols, tables, and UI files.
pub fn locate_query(facts: &AstFactsIndex, query: &str) -> Result<String, CtxError> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Err(CtxError::InvalidArgs(
            "locate query must be non-empty".to_owned(),
        ));
    }

    let mut matches: Vec<serde_json::Value> = Vec::new();

    for c in &facts.crates {
        if c.name.to_ascii_lowercase().contains(&q) {
            matches.push(serde_json::json!({
                "kind": "crate",
                "name": c.name,
                "path": c.relative_path,
            }));
        }
        for sym in &c.public_symbols {
            if sym.name.to_ascii_lowercase().contains(&q)
                || sym.signature.to_ascii_lowercase().contains(&q)
            {
                matches.push(serde_json::json!({
                    "kind": sym.kind,
                    "crate": c.name,
                    "name": sym.name,
                    "file": sym.file,
                    "line": sym.line,
                }));
            }
        }
    }

    for t in &facts.tables {
        if t.name.to_ascii_lowercase().contains(&q) {
            matches.push(serde_json::json!({
                "kind": "table",
                "name": t.name,
                "file": t.file,
                "line": t.line,
            }));
        }
    }

    for app in &facts.ui_apps {
        if app.name.to_ascii_lowercase().contains(&q) {
            matches.push(serde_json::json!({
                "kind": "ui_app",
                "name": app.name,
                "path": app.relative_path,
            }));
        }
        for f in &app.source_files {
            if f.to_ascii_lowercase().contains(&q) {
                matches.push(serde_json::json!({
                    "kind": "ui_file",
                    "app": app.name,
                    "file": f,
                }));
            }
        }
    }

    // Exact matches must survive truncation even when many signatures mention the type.
    matches.sort_by_key(|item| {
        !item["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&q))
    });
    bounded_response(
        serde_json::json!({"query": query, "total": matches.len()}),
        "matches",
        matches,
        MAX_LOCATE_BYTES,
    )
}

/// `L2` Progressive Slice (`<= 12288` bytes, `< 150 ms`): returns public signatures, traits,
/// DAG edges (`dependencies` + `dependents`), and related tables for `module_name` without private bodies.
pub fn slice_module(facts: &AstFactsIndex, module_name: &str) -> Result<String, CtxError> {
    let target = facts
        .crates
        .iter()
        .find(|c| {
            c.name == module_name
                || c.name == format!("aifina-{module_name}")
                || c.relative_path.ends_with(&format!("/{module_name}"))
        })
        .ok_or_else(|| {
            CtxError::InvalidArgs(format!(
                "unknown crate/module `{module_name}` in ast-facts.json"
            ))
        })?;

    // Prioritize traits, structs, enums, mods, then functions, fitting strictly within MAX_SLICE_BYTES.
    let mut ordered_syms: Vec<_> = target.public_symbols.iter().collect();
    ordered_syms.sort_by_key(|&s| {
        let prio = match s.kind.as_str() {
            "trait" => 0u8,
            "struct" => 1,
            "enum" => 2,
            "mod" => 3,
            _ => 4,
        };
        (prio, &s.file, s.line, &s.name)
    });

    bounded_response(
        serde_json::json!({
            "crate": target.name,
            "path": target.relative_path,
            "dependencies": target.dependencies,
            "dependents": target.dependents,
            "totalSymbols": ordered_syms.len(),
        }),
        "symbols",
        ordered_syms,
        MAX_SLICE_BYTES,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_budget_includes_jcs_escaping_and_array_separators() -> Result<(), CtxError> {
        let first = "рубль\n\"";
        let full = serde_json::json!({"matches":[first,"two"]});
        let limit = canonicalize_jcs_string(&full)
            .map_err(|e| CtxError::Json(e.to_string()))?
            .len();
        let run = |max| bounded_response(serde_json::json!({}), "matches", vec![first, "two"], max);
        assert_eq!(run(limit)?.len(), limit);
        let short: serde_json::Value =
            serde_json::from_str(&run(limit - 1)?).map_err(|e| CtxError::Json(e.to_string()))?;
        assert_eq!(short, serde_json::json!({"matches":[first]}));
        assert!(run(1).is_err());
        Ok(())
    }
}
