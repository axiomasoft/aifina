# ent.order.save — Справочная статья (A2 · ru)

- **Продукт / выпуск:** `aifina` / `A2` (`aifina-sdk`, `publish = false`)
- **Язык:** `ru`
- **Версия статьи:** `1.1.0` (`docs://aifina/A2/ru/ent.order.save/v1.1.0`)
- **Статус поддержки:** `experiment` (ограничения вставки проверяются через G16–G17; `aifina_inspect_sdk` в A2 ищет только OpenAPI-пути)
- **Закреплённые ревизии:** `erp-sdk@4f8a044b08d43077ac7f4514da4ce864873b2046`, `aifina@455fb1e0a33e6ef9c99574444cbfaa47f9718092`
- **Предыдущая согласованная версия (для возврата):** [A1 v1.0.0](../../A1/ru/ent-order-save.md) (`docs://aifina/A1/ru/ent.order.save/v1.0.0`)

## Проверенный фрагмент исходника

- **Путь в архиве:** `configs/enterprise/src/orders.rs`
- **Строки:** `41–56` (из 187)
- **SHA-256 полного файла:** `9b8ba259fff4ccc23bd3b372a7bbd6b8a401438c08da500d80345015ec2cad3b`
- **SHA-256 фрагмента (L41–L56):** `f0b33c28aef8f0104381def7405cafde60997c7c397a5eefa52f1d049bf9eadf`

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

Связанная проверка количества строк находится в `configs/enterprise/src/orders.rs:7-39` (SHA-256 фрагмента `0f404c5e6e91506fa3363ad84788e402b8ea97054f471434f8395e9b8ac64c28`).

## Переход «Заказ → добавить поле»

1. **Право (ability):** `doc.primary.draft` — `configs/enterprise/src/lib.rs:60-75` (SHA-256 файла `e76d00596338694ad2f8244be6a8528b5e1fa2827a440c9da2a9ca5afe1066a9`, фрагмента `4eaa17f6fe2a7213fcc89a3094b08a9b6ec3c3b544f398eb2f2d40f872a59ef7`). Роль в конфигурации: `order_manager` (`personaBinding: sales_manager`, `configs/enterprise/enterprise-config.v2.yaml:88-97`).
2. **Место (слот размещения):**
   - Подтверждённый слот desktop: `doc.sales_invoice.header.right` (`enterprise-config.v2.yaml:97`, `ui_plugin_l1.rs:18`).
   - Резервный слот (факультативное поле / compact H20 «Инспектор → Дополнительные поля»): `doc.common.extra_attributes` (`crates/aifina-studio/src/ui_plugin_l1.rs:13`, SHA-256 файла `9dd4213ceeb5bfea14014b6dad07906763b3ab2250a66d33cb303cd85ca8e9e8`).
   - Запрещённый слот для сторонних расширений: `nav.sidebar.after` (`ui_plugin_l1.rs:11`, отказ `403 aifina.ui_plugin.slot_forbidden`).
   - Обязательное поле «Куратор» в неизвестном `doc.*` блокируется с `aifina.ui_plugin.required_slot_unavailable` (Z323).
3. **Образец П v4 (Z323):** поле «Куратор» → исправленная подпись «Куратор заказа», значение «Анна», сохраняется в изолированной песочнице отдельно от установки P (Z322). Проверено на отдельном срезе `aifina@8b2edf272de93e4842d7d62b0f53f886712e3d3e` в G29a (Flutter) и G29b (Vue).
4. **Профиль CLI:** `aifina-cli` (`aifina check --json`, `aifina mcp dev`). В срезе A2 (`455fb1e0a33e`) инструмент `aifina_inspect_sdk` (`crates/aifina-cli/src/tools.rs:74-92`, SHA-256 файла `4fa94889405cf5516310af217e4c2a5158d65bcc95044b5498a70043a56e30ef`) ищет только OpenAPI-пути и не возвращает команду `ent.order.save`. Раздельное чтение слотов и команд (`includeSlots`/`includeCommands`) доступно в более позднем `aifina@8b2edf272de9` (G16) и не подменяет базовую сборку A2.
5. **Связанные схемы и примеры (по условиям):**
   - Контракт DTO: `contracts/sales-order-v1.contract.json` (`economicDate` без сдвига часового пояса, `QtyScaled11` → `QtyMicro`).
   - Схема транспорта: `contracts/wit/axioma-transport-2.0.wit` (`erp-sdk@4f8a044b08d4`, SHA-256 `79925a7f6b5cd73219495a6bdfc2a8c3e705a92dedc6c5422648a581d7d3779f`).
   - HTTP-клиент (G23): `clients/aifina-sdk-client` (`aifina-sdk-client`).
   - Окно Flutter (G24): `examples/flutter-grid`.
   - Окно Vue (G25): `examples/vue-grid`.

## Известные ограничения размещения

- `ent.order.save` — ключ команды, а **не** HTTP-маршрут (`httpBinding: null`). Не придумывать одноимённый HTTP-адрес.
- В backend `configs/enterprise/src/orders.rs` на A2 нет столбца `curator` — «Куратор заказа» хранится в песочнице UI-образца (Z323).
- Расхождение проверок `required`: Rust `ui_plugin_l1.rs` проверяет слот и запрещённые ключи границ (`org_id`, `tenant_id`) без учёта флага `required`, тогда как Flutter (`af_form_renderer.dart`) и Vue (`ContributionRegistry.ts`) блокируют обязательное поле в недоступном слоте.
- Известный пробел Vue (G29b): `AfPersonaShell.vue:11368` передаёт `extra` (`doc.common.extra_attributes`) без `:bindings` / `@change`.
- Публикация в публичный реестр закрыта (`publish = false`, `open_source_commit_and_archive_only`).
- Поиск в индексе агента не добавляет инструментов MCP, не выдаёт прав и не исполняет `ent.order.save`.

## Отказ и восстановление

При подаче одноимённого примера другой версии, файла из `main` или при разрыве связи со схемой стабильная публикация блокируется с указанием причины и ссылки на совместимый пример `docs://aifina/A2/ru/ent.order.save/v1.1.0`. Предыдущая согласованная статья остаётся доступной. Для полного отката к предыдущему выпуску откройте [A1 v1.0.0](../../A1/ru/ent-order-save.md).
