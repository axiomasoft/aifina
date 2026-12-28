# ent.order.save — Базовая статья (A1 · ru · устарела)

- **Продукт / выпуск:** `aifina` / `A1` (`aifina-sdk`, `publish = false`)
- **Язык:** `ru`
- **Версия статьи:** `1.0.0` (`docs://aifina/A1/ru/ent.order.save/v1.0.0`)
- **Статус поддержки:** `deprecated` (сохранена для отката; автоматический переход на A2 запрещён)
- **Закреплённые ревизии:** `erp-sdk@77fccec83304ab4d82e4973383af726c9443e184`, `aifina@b0fef2880506e26dcb237da82fdcc443fcde9b71`
- **Замена (только явный выбор):** `docs://aifina/A2/ru/ent.order.save/v1.1.0`

## Проверенный фрагмент исходника (A1)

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

## Ограничения A1

- `ent.order.save` является ключом команды, а не HTTP-маршрутом (`httpBinding: null`).
- Инструмент `aifina_inspect_sdk` в A1 ищет только OpenAPI-пути и не возвращает команду `ent.order.save`.
- Поиск по прежнему индексу не выдаёт разрешений и не исполняет команды.
