//! Permission filtering, turn relevance scoring and bounded anchor-preserving disclosure.
use super::catalog::ToolId;
use sha2::{Digest, Sha256};

/// Fixed-point token centroid. Each lexical feature votes for one signed dimension.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Centroid([i16; 32]);

impl Centroid {
    /// Convert a query or descriptor to the same deterministic feature space.
    pub fn from_text(text: &str) -> Self {
        let mut vector = Self::default();
        for word in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let hash = Sha256::digest(word.to_lowercase().as_bytes());
            let bin = usize::from(hash[0] % 32);
            vector.0[bin] = vector.0[bin].saturating_add(if hash[1] & 1 == 0 { 1 } else { -1 });
        }
        vector
    }

    fn score(&self, other: &Self) -> i64 {
        self.0
            .iter()
            .zip(other.0)
            .map(|(&a, b)| i64::from(a) * i64::from(b))
            .sum()
    }
}

/// One candidate and its server-derived authorization decision.
pub struct Candidate<'a, T> {
    /// Catalog identity for the stable anchors and mandatory prohibitions.
    pub id: Option<ToolId>,
    /// Published MCP name.
    pub name: &'a str,
    /// Searchable description.
    pub description: &'a str,
    /// Result of live registry or snapshot filtering.
    pub authorized: bool,
    /// Descriptor to return.
    pub tool: &'a T,
}

/// Stateless per-turn selector. Small permission sets are never padded with unauthorized tools.
pub struct ProgressiveDisclosureRouter;
impl ProgressiveDisclosureRouter {
    /// Filter first, prioritize permitted anchors and centroid matches, then order for the wire.
    pub fn select<'a, T: 'a>(
        candidates: impl IntoIterator<Item = Candidate<'a, T>>,
        intent: &str,
        limit: usize,
    ) -> Vec<&'a T> {
        let intent = Centroid::from_text(intent);
        let unranked = intent == Centroid::default();
        let mut ranked: Vec<_> = candidates
            .into_iter()
            .filter(|c| c.authorized && !c.id.is_some_and(ToolId::ai_forbidden))
            .map(|c| {
                let score = if unranked {
                    0
                } else {
                    intent.score(&Centroid::from_text(&format!(
                        "{} {}",
                        c.name, c.description
                    )))
                };
                (c.id.is_some_and(ToolId::is_anchor), score, c)
            })
            .collect();
        ranked.sort_unstable_by(|(anchor_a, score_a, a), (anchor_b, score_b, b)| {
            anchor_b
                .cmp(anchor_a)
                .then(score_b.cmp(score_a))
                .then_with(|| a.name.encode_utf16().cmp(b.name.encode_utf16()))
        });
        ranked.truncate(limit.clamp(8, 15));
        ranked.sort_unstable_by(|a, b| a.2.name.encode_utf16().cmp(b.2.name.encode_utf16()));
        ranked.into_iter().map(|(_, _, c)| c.tool).collect()
    }
}

#[test]
fn progressive_disclosure_and_budget_smoke() {
    use crate::mcp::pagination::{JcsBudget, SafePageBuilder};
    let names: Vec<_> = (1..=128)
        .map(|i| match i {
            1 => "ledger__summary".to_owned(),
            113 => "𐀀".to_owned(),
            114 => "\u{E000}".to_owned(),
            _ => format!("tool__{i:03}"),
        })
        .collect();
    for (limit, expected) in [(0, 8), (12, 12), (100, 15)] {
        let selection = ProgressiveDisclosureRouter::select(
            names.iter().zip(1..=128).map(|(name, id)| Candidate {
                id: Some(ToolId::Business(id)),
                name,
                description: "",
                authorized: true,
                tool: name,
            }),
            "ledger summary",
            limit,
        );
        assert_eq!(selection.len(), expected);
        assert!(selection.contains(&&names[0]));
        for anchor in &names[112..116] {
            assert!(selection.contains(&anchor));
        }
        assert!(
            selection
                .windows(2)
                .all(|p| p[0].encode_utf16().lt(p[1].encode_utf16()))
        );
        let page = SafePageBuilder::new(&[1; 32], b"test")
            .unwrap()
            .build(&selection, |s| s, None)
            .unwrap();
        assert_eq!(page.tools.len(), expected);
        assert!(JcsBudget::Result.encode(&page).is_ok());
    }
}

pub(super) fn list_live_tools(
    catalog: &super::catalog::ToolCatalog<'static>,
    legacy: &[aifina_authz::McpToolDescriptor],
    params: &serde_json::Value,
    ctx: &aifina_core::TenantCtx,
    snapshot: &aifina_authz::SubjectSnapshot,
    sibling: bool,
) -> Result<serde_json::Value, aifina_core::ProblemDetails> {
    use super::{budget_problem, pagination::SafePageBuilder};
    use aifina_core::ProblemDetails;
    use serde_json::json;
    use std::{borrow::Cow, sync::LazyLock};

    // Stateless requests share no cursor storage. Only the server-side signing secret is retained.
    static KEY: LazyLock<Result<[u8; 32], getrandom::Error>> = LazyLock::new(|| {
        let mut key = [0; 32];
        getrandom::fill(&mut key)?;
        Ok(key)
    });
    let key = KEY.as_ref().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.internal.unexpected",
            "cursor signing key unavailable",
        )
    })?;
    let param = |name: &str| {
        params
            .get(name)
            .map(|v| {
                v.as_str().ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "expected a string list parameter",
                    )
                })
            })
            .transpose()
    };
    let intent = param("query")?.unwrap_or("");
    let cursor = param("cursor")?;
    enum Listed<'a> {
        Canonical(&'a str, &'a super::catalog::CatalogEntry<'static>),
        Registered(&'a aifina_authz::McpToolDescriptor),
    }
    let canonical = catalog
        .entries()
        .filter(|(_, t)| t.definition.id.in_scope(sibling))
        .map(|(n, t)| Listed::Canonical(n, t));
    let registered = legacy
        .iter()
        .filter(|t| !sibling && catalog.get(&t.name).is_none())
        .map(Listed::Registered);
    let entries: Vec<_> = canonical.chain(registered).collect();
    let selected = ProgressiveDisclosureRouter::select(
        entries.iter().map(|tool| match tool {
            Listed::Canonical(name, t) => Candidate {
                name,
                description: t.definition.description,
                id: Some(t.definition.id),
                authorized: !t.definition.ai_forbidden()
                    && snapshot.has_effective_ability(t.definition.ability),
                tool,
            },
            Listed::Registered(t) => Candidate {
                name: &t.name,
                description: &t.description,
                id: None,
                authorized: !super::is_forbidden_mcp_tool(&t.name),
                tool,
            },
        }),
        intent,
        15,
    );
    let descriptors = selected.into_iter().map(|entry| match entry {
        Listed::Canonical(_,tool) => tool.descriptor().map(Cow::Borrowed)
            .map_err(|e| ProblemDetails::from_code("aifina.internal.unexpected", e.to_string())),
        Listed::Registered(t) => {
            let read_only = aifina_authz::lookup_ability(&t.ability_key)
                .is_some_and(|spec| spec.write_tier == aifina_authz::WriteTier::Tier0Read);
            let annotations = super::catalog::ToolAnnotations {
                read_only_hint: read_only, destructive_hint: !read_only, idempotent_hint: read_only,
                open_world_hint: !matches!(t.name.as_str(), "aifina.query" | "aifina.payroll.summary"),
            };
            Ok(Cow::Owned(json!({
                "name":t.name, "description":t.description, "inputSchema":t.input_schema,
                "aiForbidden":false, "annotations":annotations,
                "_meta":{"ability":t.ability_key,"ai_forbidden":false,"annotations":annotations},
                "x-provenance":"aifina-authz/McpToolRegistry",
            })))
        }
    }).collect::<Result<Vec<_>, ProblemDetails>>()?;
    let page = SafePageBuilder::for_listing(key, ctx, snapshot, sibling, intent)
        .map_err(budget_problem)?
        .build(
            &descriptors,
            |d| d["name"].as_str().unwrap_or_default(),
            cursor,
        )
        .map_err(budget_problem)?;
    serde_json::to_value(page)
        .map_err(|e| ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string()))
}
