# Wave 2 · реестр внешних входов

Этот файл является входным контролем для срезов, которые меняют внешний пакет, SDK или портал. Наличие каталога само по себе не считается готовностью. Срез допускается только при совпадении требуемого SHA, рабочей команды проверки и версии инструментов.

## Как проверять

```bash
export AIFINA_PROJECTS_ROOT="${AIFINA_PROJECTS_ROOT:-$HOME/projects}"
for repo in packages/erp-sdk packages/tariffler packages/controllm packages/agentools packages/agenthub packages/paritone packages/billium-rust packages/portal-kit packages/pubhub packages/themeon; do
  path="$AIFINA_PROJECTS_ROOT/$repo"
  test -d "$path" && printf '%s ' "$repo" && git -C "$path" rev-parse HEAD || printf '%s ABSENT\n' "$repo"
done
```

| Внешний вход | Ожидаемый checkout | Наблюдаемое состояние на текущей базе | Статус допуска | Срезы |
|---|---|---|---|---|
| `packages/erp-sdk` | `4f8a044b08d43077ac7f4514da4ce864873b2046` | Совпадает | READY | 03a, 03b, 04c, 09a |
| `packages/tariffler` | `371dcbd8b064215dd9c4cff34e74ed26997198d7` | Локальный HEAD `6cedbc6cae105875cf68e4f64a029d99acea68b3` | BLOCKED до сверки происхождения | 03c, 01d, 07a |
| `packages/controllm` | Закрепить SHA поставки до начала 03d | Локальный HEAD `10adc045d5d137e17c8d96a1a4b22ea2c79beaed` | BLOCKED до фиксации SHA и conformance | 03d, 03e |
| `packages/agentools` | `8c3126d9219aa7cc1f12cbd6698dbc9acea03805` | Совпадает | READY | 03f, 06e |
| `packages/agenthub` | `05681ec6e3d4ea46599f9183524f7f274dffc7fe` | Совпадает | READY | 06e |
| `packages/paritone` | `27d3e21acb84d6ad4e8f9cd86d5dfdab54638d93` | Клонирован, HEAD `9eaf071823b7fb751aa18f92baa498733ae9e980` (ожидаемый SHA — предок) | READY (read-only инвентаризация `03a`) | 03a–03f, 09a |
| `packages/billium-rust` | `434971e30974d0a38cabc9eff06dc687fc8784d6` | Клонирован, HEAD `7242aa5433063d9454590e79ac98c0334bc5b918` (ожидаемый SHA — предок) | READY | 03e, 07d, 08b |
| `packages/portal-kit` | `c856176b94b9e8e917425cabfa2200aa89da95b7` | Клонирован, HEAD `1dc5ffd0dc7ae0b7cf36aa25a646e8c1af99ce8b` (ожидаемый SHA — предок) | READY | 08a–08f, W1-M8a |
| `packages/pubhub` | `9a34b34e57683eaba1185c95b504387c9ba4e945` | Клонирован, HEAD `2ce4251fad87953bcdde8113528b9edc74490c4e` (ожидаемый SHA — предок) | READY | 07b–07e, 08c |
| `packages/themeon` | `372e439983ee38db8832487272224a8c33db995c` | Клонирован, HEAD `cd643b9987e0d7e1d6b18907e7c7459954d9b4b6` (ожидаемый SHA — предок) | READY | 04a, 04g, 08f |

## Правила остановки

1. Срез с внешним входом в статусе `BLOCKED` не создаёт адаптер, fixture или временный stub. Разрешена только инвентаризация в пределах write-set.
2. Перед передачей права записи приложить `git rev-parse HEAD`, `git diff --exit-code`, lock-файл и результат поставщика по Wire, Schema и Behavior.
3. Если фактический checkout отличается от ожидаемого, обновить этот реестр и `02-FLEXCRM-ADOPTION-SUMMARY.md` одной операцией после подтверждения владельца. Нельзя молча использовать локальный HEAD.
4. Срезы без внешнего входа могут стартовать при выполнении общего допуска W1 и своего JIT-среза. `03a` остаётся инвентаризационным до готовности Paritone. `05a` может строить реестр схемы после допуска W1.

