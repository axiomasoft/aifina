use super::*;

fn collect_transitive_ancestors(plan_dir: &Path, target: &str) -> Result<String, String> {
    use std::collections::{BTreeSet, VecDeque};
    let mut visited = BTreeSet::new();
    // `aifina-gate.sh` always requires P1.7 and its own accepted ancestors, even when a card
    // (such as a refined P10.x spec without a dependency row) does not reach P1.7 itself.
    let mut queue = VecDeque::from([target.to_owned(), "P1.7".to_owned()]);
    while let Some(id) = queue.pop_front() {
        let mut found = None;
        for phase_entry in std::fs::read_dir(plan_dir.join("phases")).map_err(|e| e.to_string())? {
            let phase_dir = phase_entry.map_err(|e| e.to_string())?.path();
            if !phase_dir.is_dir() {
                continue;
            }
            for card_entry in std::fs::read_dir(&phase_dir).map_err(|e| e.to_string())? {
                let p = card_entry.map_err(|e| e.to_string())?.path();
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&format!("{id}-")) && n.ends_with(".md"))
                {
                    found = Some(p);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let card_path = found.ok_or_else(|| format!("card `{id}` not found in plan/phases"))?;
        let text = std::fs::read_to_string(&card_path).map_err(|e| e.to_string())?;
        if let Some(dep_line) = text
            .lines()
            .find(|l| l.starts_with("| **Concrete Dependencies** |"))
        {
            let mut rest = dep_line;
            while let Some(pos) = rest.find('P') {
                let sub = &rest[pos..];
                let tok: String = sub
                    .chars()
                    .take_while(|c| *c == 'P' || c.is_ascii_digit() || *c == '.')
                    .collect();
                if tok.starts_with('P')
                    && tok.contains('.')
                    && tok != id
                    && visited.insert(tok.clone())
                {
                    queue.push_back(tok);
                }
                rest = &rest[pos + 1..];
            }
        }
    }
    visited.insert("P1.7".to_owned());
    visited.remove(target);
    Ok(visited.into_iter().collect::<Vec<_>>().join(" "))
}

#[test]
fn aifina_gate_print_plan_validates_dag_across_phases_and_fails_on_missing_parent()
-> Result<(), String> {
    let root = repo_root()?;
    let plan_dir = root.join("plan");
    let gate = root.join("tools/bin/aifina-gate.sh");

    for card in ["P1.7", "P2.2", "P4.5", "P5.1", "P10.6", "P12.5"] {
        let accepted = collect_transitive_ancestors(&plan_dir, card)?;
        let out = Command::new(&gate)
            .arg("--print-plan")
            .env("AIFINA_GATE_CARD", card)
            .env("AIFINA_ACCEPTED_CARDS", &accepted)
            .env("AIFINA_PLAN_DIR", &plan_dir)
            .output()
            .map_err(|e| e.to_string())?;
        assert!(
            out.status.success(),
            "--print-plan failed for {card} (accepted={accepted}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Broken DAG (P2.2 without P2.1) -> MUST exit 2
    let bad = Command::new(&gate)
        .arg("--print-plan")
        .env("AIFINA_GATE_CARD", "P2.2")
        .env("AIFINA_ACCEPTED_CARDS", "P1.7")
        .env("AIFINA_PLAN_DIR", &plan_dir)
        .output()
        .map_err(|e| e.to_string())?;
    assert_eq!(bad.status.code(), Some(2), "broken DAG must exit 2");
    Ok(())
}
