# ent.order.save — Reference Article (A2 · en)

- **Product / release:** `aifina` / `A2` (`aifina-sdk`, `publish = false`)
- **Language:** `en`
- **Article version:** `1.1.0` (`docs://aifina/A2/en/ent.order.save/v1.1.0`)
- **Support state:** `experiment` (insertion checks tracked via G16–G17; A2 `aifina_inspect_sdk` searches OpenAPI paths only)
- **Pinned revisions:** `erp-sdk@4f8a044b08d43077ac7f4514da4ce864873b2046`, `aifina@455fb1e0a33e6ef9c99574444cbfaa47f9718092`
- **Previous agreed release (rollback):** [A1 v1.0.0](../../A1/ru/ent-order-save.md) (`docs://aifina/A1/ru/ent.order.save/v1.0.0`)

## Verified Archive Fragment

- **Archive path:** `configs/enterprise/src/orders.rs`
- **Lines:** `41–56` (of 187)
- **Full file SHA-256:** `9b8ba259fff4ccc23bd3b372a7bbd6b8a401438c08da500d80345015ec2cad3b`
- **Fragment SHA-256 (L41–L56):** `f0b33c28aef8f0104381def7405cafde60997c7c397a5eefa52f1d049bf9eadf`

```rust
pub(super) async fn save(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    v: &Value,
    pg: bool,
) -> Result<()> {
    let id = key(v, "id", "ord")?;
    let stage = key(v, "stageId", "csg")?;
    let day = BusinessDate::deserialize(&v["economicDate"]).map_err(invalid)?;
    let date = day.to_string();
    if !(1900..=2999).contains(&day.inner().year()) {
        return Err(invalid("date"));
    }
    let month = format!("{}-01", &date[..7]);
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
```

Line quantity validation lives at `configs/enterprise/src/orders.rs:7-39` (fragment SHA-256 `0f404c5e6e91506fa3363ad84788e402b8ea97054f471434f8395e9b8ac64c28`).

## Workflow: Order -> Add Field ("Заказ → добавить поле")

1. **Ability:** `doc.primary.draft` — `configs/enterprise/src/lib.rs:60-75` (file SHA-256 `e76d00596338694ad2f8244be6a8528b5e1fa2827a440c9da2a9ca5afe1066a9`, fragment SHA-256 `4eaa17f6fe2a7213fcc89a3094b08a9b6ec3c3b544f398eb2f2d40f872a59ef7`). Role: `order_manager` (`personaBinding: sales_manager`, `configs/enterprise/enterprise-config.v2.yaml:88-97`).
2. **Placement slots:**
   - Confirmed desktop slot: `doc.sales_invoice.header.right` (`enterprise-config.v2.yaml:97`, `ui_plugin_l1.rs:18`).
   - Fallback slot (optional field / compact H20 Inspector): `doc.common.extra_attributes` (`crates/aifina-studio/src/ui_plugin_l1.rs:13`, file SHA-256 `9dd4213ceeb5bfea14014b6dad07906763b3ab2250a66d33cb303cd85ca8e9e8`).
   - Forbidden 3rd-party slot: `nav.sidebar.after` (`ui_plugin_l1.rs:11`, rejected `403 aifina.ui_plugin.slot_forbidden`).
   - Required field "Куратор" in unknown `doc.*` is blocked with `aifina.ui_plugin.required_slot_unavailable` (Z323).
3. **Sample П v4 (Z323):** "Куратор" -> fixed label "Куратор заказа", saved value "Анна" in isolated sandbox, distinct from P installation (Z322). Verified at `aifina@8b2edf272de93e4842d7d62b0f53f886712e3d3e` in G29a (Flutter) and G29b (Vue).
4. **CLI profile:** `aifina-cli` (`aifina check --json`, `aifina mcp dev`). At A2 (`455fb1e0a33e`), `aifina_inspect_sdk` (`crates/aifina-cli/src/tools.rs:74-92`, file SHA-256 `4fa94889405cf5516310af217e4c2a5158d65bcc95044b5498a70043a56e30ef`) searches OpenAPI paths only and does not expose command `ent.order.save`. Split `includeSlots`/`includeCommands` lives in later `aifina@8b2edf272de9` (G16) and never silently replaces A2.
5. **Conditional schemas & examples:**
   - DTO contract: `contracts/sales-order-v1.contract.json` (`economicDate` without TZ shift, `QtyScaled11` -> `QtyMicro`).
   - Transport WIT: `contracts/wit/axioma-transport-2.0.wit` (`erp-sdk@4f8a044b08d4`, SHA-256 `79925a7f6b5cd73219495a6bdfc2a8c3e705a92dedc6c5422648a581d7d3779f`).
   - HTTP client (G23): `clients/aifina-sdk-client`.
   - Flutter window (G24): `examples/flutter-grid`.
   - Vue window (G25): `examples/vue-grid`.

## Known Placement Limitations

- `ent.order.save` is a command key, **not** an HTTP route (`httpBinding: null`). Never invent an HTTP endpoint of the same name.
- Backend `configs/enterprise/src/orders.rs` at A2 has no `curator` column; "Куратор заказа" stays in sandbox UI (Z323).
- Rust `ui_plugin_l1.rs` enforces slot allowlist and boundary keys (`org_id`, `tenant_id`) without checking `required`, whereas Flutter (`af_form_renderer.dart`) and Vue (`ContributionRegistry.ts`) block required fields on unavailable slots.
- Vue gap (G29b): `AfPersonaShell.vue:11368` mounts `extra` (`doc.common.extra_attributes`) without `:bindings` / `@change`.
- Registry publication remains disabled (`publish = false`, `open_source_commit_and_archive_only`).
- Agent index search never adds MCP tools, never grants permissions, and never executes `ent.order.save`.

## Rejection & Rollback

Submitting a same-named example from another release, a `main`-branch example, or a broken schema link blocks stable publication and returns a link to the compatible example `docs://aifina/A2/en/ent.order.save/v1.1.0`. The previous agreed article remains intact.
