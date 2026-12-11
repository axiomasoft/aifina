use super::*;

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

    // Truncate matches greedily so the canonical JCS output strictly fits `<= MAX_LOCATE_BYTES` (2560 B).
    let total_found = matches.len();
    let mut kept = Vec::new();
    for item in matches {
        kept.push(item);
        let probe = serde_json::json!({
            "query": query,
            "total": total_found,
            "matches": kept,
        });
        let candidate =
            canonicalize_jcs_string(&probe).map_err(|e| CtxError::Json(e.to_string()))?;
        if candidate.len() > MAX_LOCATE_BYTES {
            kept.pop();
            break;
        }
    }

    let final_obj = serde_json::json!({
        "query": query,
        "total": total_found,
        "matches": kept,
    });
    let out = canonicalize_jcs_string(&final_obj).map_err(|e| CtxError::Json(e.to_string()))?;
    if out.len() > MAX_LOCATE_BYTES {
        return Err(CtxError::InvalidArgs(format!(
            "locate response exceeded {MAX_LOCATE_BYTES} bytes"
        )));
    }
    Ok(out)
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
    let mut ordered_syms = target.public_symbols.clone();
    ordered_syms.sort_by_key(|s| {
        let prio = match s.kind.as_str() {
            "trait" => 0u8,
            "struct" => 1,
            "enum" => 2,
            "mod" => 3,
            _ => 4,
        };
        (prio, s.file.clone(), s.line, s.name.clone())
    });

    let total_syms = ordered_syms.len();
    let mut kept_syms = Vec::new();
    for sym in ordered_syms {
        kept_syms.push(sym);
        let probe = serde_json::json!({
            "crate": target.name,
            "path": target.relative_path,
            "dependencies": target.dependencies,
            "dependents": target.dependents,
            "totalSymbols": total_syms,
            "symbols": kept_syms,
        });
        let encoded = canonicalize_jcs_string(&probe).map_err(|e| CtxError::Json(e.to_string()))?;
        if encoded.len() > MAX_SLICE_BYTES {
            kept_syms.pop();
            break;
        }
    }

    let final_slice = serde_json::json!({
        "crate": target.name,
        "path": target.relative_path,
        "dependencies": target.dependencies,
        "dependents": target.dependents,
        "totalSymbols": total_syms,
        "symbols": kept_syms,
    });
    let out = canonicalize_jcs_string(&final_slice).map_err(|e| CtxError::Json(e.to_string()))?;
    if out.len() > MAX_SLICE_BYTES {
        return Err(CtxError::InvalidArgs(format!(
            "slice output for `{module_name}` exceeded {MAX_SLICE_BYTES} bytes"
        )));
    }
    Ok(out)
}
