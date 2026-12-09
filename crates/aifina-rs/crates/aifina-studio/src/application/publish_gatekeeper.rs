//! Synchronous admission of an attested revision before the store's head CAS.
use super::bundle_service::{AxiomaIrBundle, items};
use crate::{
    domain::catalog_guard::{CatalogGuard, validate_slot},
    domain::invalid,
    ports::PublishGateValidator,
};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use petgraph::{algo::tarjan_scc, graphmap::DiGraphMap};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Trusted reference snapshot supplied at the expected parent revision.
#[derive(Default)]
pub struct ReferenceLock {
    /// Fully qualified external objects and their entity kinds.
    pub external: BTreeMap<String, String>,
    /// Local objects referenced from already-published modules.
    pub retained: BTreeSet<String>,
    /// Current renderer documents keyed by the external entity they extend.
    pub host_forms: BTreeMap<String, aifina_ports::UiSchemaDocument>,
}

/// Check all four gates before returning canonical revision bytes to the CAS writer.
pub fn prepare_revision(
    bundle: &AxiomaIrBundle,
    previous: Option<&AxiomaIrBundle>,
    lock: &ReferenceLock,
    validator: &dyn PublishGateValidator,
    trusted_keys: &BTreeMap<String, VerifyingKey>,
) -> Result<Vec<u8>, ProblemDetails> {
    let ast = &bundle.ast;
    check_composition(ast, lock)?;
    if let Some(old) = previous {
        bundle.reconcile(old)?;
    }
    check_references(ast, lock)?;
    validator.validate(bundle)?;
    let att = &ast["publishGates"]["attestation"];
    if att["bundleAstSha256"] != bundle.ast_digest()? {
        return Err(crate::domain::ir_problem("IR_BUNDLE_DIGEST_MISMATCH"));
    }
    let key = att["verifierId"]
        .as_str()
        .and_then(|id| trusted_keys.get(id))
        .ok_or_else(|| invalid("Untrusted attestation verifier"))?;
    let signature = att["signatureEd25519"]
        .as_str()
        .ok_or_else(|| invalid("Missing Ed25519 attestation"))?;
    let sig =
        Signature::from_slice(&STANDARD.decode(signature).map_err(invalid)?).map_err(invalid)?;
    let mut signed = att.clone();
    signed
        .as_object_mut()
        .ok_or_else(|| invalid("Missing attestation"))?
        .remove("signatureEd25519");
    key.verify_strict(&canonicalize_jcs_bytes(&signed).map_err(invalid)?, &sig)
        .map_err(invalid)?;
    bundle.jcs()
}

fn check_composition(ast: &Value, lock: &ReferenceLock) -> Result<(), ProblemDetails> {
    let guard = CatalogGuard::from_schema().map_err(|e| invalid(format!("{e:?}")))?;
    let mut matched = BTreeSet::new();
    let mut check = |roots: Vec<Value>, slots: Vec<&Value>, host: Option<&str>, depth, primary| {
        let mut roots = roots;
        let mut registered = BTreeSet::new();
        for slot in slots {
            let name = slot.as_str().ok_or_else(|| invalid("Invalid slot"))?;
            validate_slot(name)?;
            if !registered.insert(name) {
                return Err(invalid("Duplicate page slot"));
            }
            let mut children = Vec::new();
            for (index, ext) in items(ast, "moduleLinks")
                .enumerate()
                .filter(|(_, e)| e["slot"] == name)
            {
                let target = ext["target"]
                    .as_str()
                    .ok_or_else(|| invalid("Missing extension target"))?;
                if host.is_some_and(|entity| target != entity)
                    || (host.is_none() && lock.host_forms.contains_key(target))
                {
                    continue;
                }
                if name.starts_with("doc.") && name.split('.').nth(1) != target.rsplit('.').next() {
                    return Err(invalid("Extension slot belongs to another document type"));
                }
                matched.insert(index);
                children.extend(items(ext, "ui_nodes").cloned());
            }
            if !children.is_empty() {
                let [root] = roots.as_mut_slice() else {
                    return Err(invalid("An extended page requires one root"));
                };
                root["children"]
                    .as_array_mut()
                    .ok_or_else(|| invalid("Missing extension host"))?
                    .push(serde_json::json!({"component":"AfSection","children":children}));
            }
        }
        if roots.len() > 1 {
            return Err(invalid("Multiple page roots"));
        }
        guard.composition(&roots, None, depth, primary)
    };
    for page in items(ast, "pages") {
        check(
            items(page, "ui_nodes").cloned().collect(),
            items(page, "slots").collect(),
            None,
            page["maxNestingDepth"].as_u64().unwrap_or(0) as usize,
            page["primaryActionCount"].as_u64().unwrap_or(0) as usize,
        )?;
    }
    for (target, form) in &lock.host_forms {
        if items(ast, "moduleLinks").any(|ext| ext["target"] == target.as_str()) {
            let doc = &form.schema_json;
            let slots = items(doc, "namedSlots")
                .chain(doc["root"].get("slot"))
                .collect();
            check(
                vec![doc["root"].clone()],
                slots,
                Some(target),
                doc["cognitiveBudget"]["maxContainerDepth"]
                    .as_u64()
                    .unwrap_or(2) as usize,
                doc["cognitiveBudget"]["maxPrimaryActions"]
                    .as_u64()
                    .unwrap_or(1) as usize,
            )?;
        }
    }
    if matched.len() != items(ast, "moduleLinks").count() {
        return Err(invalid("Extension slot absent from page registry"));
    }
    Ok(())
}

fn check_references(ast: &Value, lock: &ReferenceLock) -> Result<(), ProblemDetails> {
    let module = ast["moduleKey"]
        .as_str()
        .ok_or_else(|| invalid("Missing module"))?;
    let mut entities = BTreeMap::new();
    let mut graph = DiGraphMap::<&str, ()>::new();
    for (group, kind) in [("catalogs", "catalog"), ("documents", "document")] {
        for entity in items(ast, group) {
            let name = entity["key"]
                .as_str()
                .ok_or_else(|| invalid("Missing entity key"))?;
            if entities
                .insert(format!("{module}.{name}"), (name, kind))
                .is_some()
            {
                return Err(invalid("Duplicate entity key"));
            }
            graph.add_node(name);
        }
    }
    if lock.retained.iter().any(|id| !entities.contains_key(id)) {
        return Err(invalid("IR_REFERENCE_LOCK"));
    }
    let resolve = |fq: &str, kind: Option<&str>| {
        let actual = entities
            .get(fq)
            .map(|p| p.1)
            .or_else(|| lock.external.get(fq).map(String::as_str));
        if actual.is_none() || kind.is_some() && kind != actual {
            return Err(invalid(format!("IR_REFERENCE_LOCK: {fq}")));
        }
        Ok(entities.get(fq).map(|p| p.0))
    };
    for entity in items(ast, "catalogs")
        .chain(items(ast, "documents"))
        .chain(items(ast, "infoRegisters"))
    {
        for field in items(entity, "fields")
            .chain(items(entity, "headerFields"))
            .chain(items(entity, "lineCollections").flat_map(|line| items(line, "fields")))
        {
            let r = &field["ref"];
            let legacy = field["refTarget"].as_str();
            let target =
                if let (Some(m), Some(k)) = (r["targetModule"].as_str(), r["targetKey"].as_str()) {
                    let fq = format!("{m}.{k}");
                    if legacy.is_some_and(|s| s != fq) {
                        return Err(invalid("Conflicting reference targets"));
                    }
                    resolve(&fq, r["targetKind"].as_str())?
                } else if let Some(fq) = legacy {
                    resolve(fq, None)?
                } else if field["kind"] == "ref_ulid" {
                    return Err(invalid("Missing reference target"));
                } else {
                    continue;
                };
            if field["required"] == true
                && let Some(target) = target
                && let Some(owner) = entity["key"].as_str()
            {
                graph.add_edge(owner, target, ());
            }
        }
    }
    for report in items(ast, "reports") {
        resolve(
            report["rootEntity"]
                .as_str()
                .ok_or_else(|| invalid("Missing report entity"))?,
            None,
        )?;
    }
    for reg in items(ast, "accumulationRegisters").chain(items(ast, "infoRegisters")) {
        for dim in items(reg, "dimensions") {
            if let Some(fq) = dim["refTarget"].as_str() {
                resolve(fq, None)?;
            }
        }
    }
    for e in items(ast, "moduleLinks") {
        for target in [&e["target"], &e["module_link"]["ref"]] {
            resolve(
                target
                    .as_str()
                    .ok_or_else(|| invalid("Invalid module link"))?,
                None,
            )?;
        }
    }
    if tarjan_scc(&graph)
        .iter()
        .any(|scc| scc.len() > 1 || graph.contains_edge(scc[0], scc[0]))
    {
        return Err(crate::domain::ir_problem("IR_CYCLE_ALL_REQUIRED"));
    }
    Ok(())
}

impl AxiomaIrBundle {
    /// Recheck live peer references before reactivating a historical revision.
    pub fn validate_references(&self, lock: &ReferenceLock) -> Result<(), ProblemDetails> {
        check_references(&self.ast, lock)
    }
}
