use super::*;

impl PostingRuleEngine {
    pub(super) fn resolve_overrides<'a>(
        &'a self,
        matched: Vec<&'a CompiledPostingRule>,
    ) -> Result<Vec<&'a CompiledPostingRule>, RuleError> {
        let mut suppressed = BTreeSet::new();
        for rule in &matched {
            let mut cursor = self
                .overrides_by_rule
                .get(&rule.rule_id)
                .map(String::as_str);
            while let Some(target) = cursor {
                suppressed.insert(target);
                cursor = self.overrides_by_rule.get(target).map(String::as_str);
            }
        }

        let surviving = matched
            .into_iter()
            .filter(|r| !suppressed.contains(r.rule_id.as_str()));

        // If multiple surviving rules override the same target, pick strictly highest priority.
        let mut by_override_target: BTreeMap<&str, Vec<&CompiledPostingRule>> = BTreeMap::new();
        let mut winners: Vec<&CompiledPostingRule> = Vec::new();
        for rule in surviving {
            if let Some(target) = rule.overrides.as_deref() {
                by_override_target.entry(target).or_default().push(rule);
            } else {
                winners.push(rule);
            }
        }
        for (target, mut competitors) in by_override_target {
            competitors.sort_by(|l, r| {
                r.priority
                    .cmp(&l.priority)
                    .then_with(|| l.rule_id.cmp(&r.rule_id))
            });
            if competitors.len() > 1 && competitors[0].priority == competitors[1].priority {
                return Err(RuleError::Invalid(format!(
                    "ambiguous override priority tie for `{target}` between `{}` and `{}`",
                    competitors[0].rule_id, competitors[1].rule_id
                )));
            }
            winners.push(competitors[0]);
        }

        winners.sort_by(|l, r| {
            r.priority
                .cmp(&l.priority)
                .then_with(|| l.rule_id.cmp(&r.rule_id))
        });
        Ok(winners)
    }
}
