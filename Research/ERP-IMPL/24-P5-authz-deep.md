---
type: research-deep-spec
plan: ERP-IMPL
item: P8.4
feeds: [P5.5, P2.12, P2.13]
verified: 2026-07-27
canon:
  - 05-Projects/03-Packages/AxiomaErpSdk/plans/erp/06_Roles_and_Access.md §5, §6, §9, §10
  - 05-Projects/03-Packages/AxiomaErpSdk/plans/erp/briefs/SP-12-13-PDP.md
sources:
  - 05-Projects/03-Packages/AxiomaErpSdk/plans/ERP-IMPL/findings/BP-P5-authz-pdp.md
  - 05-Projects/03-Packages/AxiomaErpSdk/plans/ERP-IMPL/findings/RAG-P2-sp12-rls.md
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/archive/ERP-IMPL/research/24-P5-authz-deep.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Archive/ERP-IMPL/research/24-P5-authz-deep.md"
archive_git_blob: 369da30aab1e5ff0d140385af6cb1fe478edc0b0
---

# Deep-spec P8.4 — `axioma_authz`: PDP `can()`, снапшот-кэш, RLS-компилятор (норматив P5.5)

Доводка блюпринта `BP-P5-authz-pdp.md` до состояния «нечего додумывать». Канон `06` заморожен
(D2): здесь — уровень кодовой спецификации, не пересмотр решений. Дельты к блюпринту/cookbook —
конечным списком §10. Deny-политик, иерархии ролей и полного ReBAC НЕТ by design (`06 §1.3`).

---

## 0. Зависимость OQ-2 (evaluator-placement) — НЕ решается здесь

Размещение AXF-evaluator'а (`axioma_expr` #17 vs `axioma_utils`) — держатель **P1.10**
(ADR-раунд #2), см. `open-questions.md` OQ-2. Норматив этой спеки **placement-нейтрален**:

- контракт evaluator'а (§1.1, §2 шаг 4) фиксируется как ИНТЕРФЕЙС (`AxfExpr`,
  `CompiledPredicate`, правила тотальности) — он не меняется от размещения;
- exec P5.5 подставляет import-пути по вердикту OQ-2; до вердикта evaluator НЕ реализуется
  ни в одной из двух точек (запрет «двух копий» — норматив item'а);
- если P5.5 стартует раньше решения OQ-2 — это блокер предусловий P5.5, не повод выбрать
  размещение самовольно.

Всё остальное в спеке от OQ-2 не зависит.

---

## 1. Финальный контракт грани `Authz` и типов

Дом: `contracts/axioma_contracts/lib/src/context/authz.dart` (потребители зовут грань из
contracts, не пакет — `02 §2.4.9`). Имена — дословно `06 §5.1`, расширение API запрещено.

### 1.1 Типы входа и двухэтажные ошибки (Δ8)

Классификация ошибок — та же двухэтажная модель, что в темпоральном слое
(`research/22-P5-temporal-deep.md §1`): **нарушение контракта конструкции = `ArgumentError`
в конструкторе типа, ДО решения; `can()` на сконструированных входах ТОТАЛЕН** — не бросает
никогда, любой исход = `Decision`.

```dart
typedef AbilityKey = String;                  // 'fin.entry.post' — только константы каталога

final class Subject {
  final String id;                            // ULID; ArgumentError при пустой строке
  final String orgId;                         // ULID; ArgumentError при пустой строке
  final List<String> roleIds;                 // неизменяемый (List.unmodifiable)
  final Map<String, Object?> attrs;           // cost_center, post_limit_minor, post_limit_currency, …
  Subject({required this.id, required this.orgId,
           List<String> roleIds = const [], Map<String, Object?> attrs = const {}})
      : ... // валидация: id.isNotEmpty, orgId.isNotEmpty — иначе ArgumentError
}

final class ResourceRef {
  final String type;                          // 'doc.document'; ArgumentError при пустой строке
  final String? id;                           // null = решение о типе (create/list)
  final String? orgId;                        // null = ГЛОБАЛЬНЫЙ ресурс (tax.rule, ref_*, regc.package)
                                              // '' ЗАПРЕЩЕНА конструктивно (ArgumentError):
                                              // именно пустая строка порождала баг `?? ''` шага 0
  final Map<String, Object?> attrs;           // state, amount_minor, currency,
                                              // amount_in_functional_minor, created_by, sensitivity, …
}

final class AuthzContext {
  final String channel;                       // ui | api | mcp | sync | system (закрытый набор — ArgumentError вне его)
  final String actorKind;                     // user | ai | system | vendor (RV-2 I3; закрытый набор)
  final int aiTier;                           // 0 для actor=user — НЕ null (RV-2 I3); ArgumentError при <0
  final Map<String, Object?> attrs;           // now (инжектированные часы), device_kind,
                                              // confirmation_present, ai_max_tier_for_action, …
}
```

Все четыре типа — immutable, с value-равенством (нужно кэшам и golden-тестам). Карты
`attrs` оборачиваются `Map.unmodifiable` в конструкторе.

AXF-предикаты — сериализуемый AST, парсера строк НЕТ (скоуп SP-UI-1):

```dart
sealed class AxfExpr {}                       // Eq, Ne, Le, Lt, Ge, Gt, And, Or, Not, Attr(path), Lit(v), Ternary
typedef CompiledPredicate = PredicateOutcome Function(AttrBag bag);
final class PredicateOutcome {
  final bool value;                           // итог предиката (тотальный: всегда true|false)
  final List<String> warnings;                // 'attr_missing:<path>' | 'attr_type:<path>' — пусто = чистое вычисление
}
```

`PredicateOutcome` вместо голого `bool` — норматив: warnings обязаны доехать до trace
(тотальность `06 §5.2`) и до правила Δ1 (§2 шаг 6). Правила evaluator'а:

- **при сохранении политики**: `Attr.path` вне словаря `06 §4.2` → ошибка валидации
  (INV-AZ-7); deploy-атрибутов в словаре нет по построению;
- **на вычислении**: атрибут из словаря, но отсутствует в bag → атом `false` +
  warning `attr_missing`; несравнимые типы (`Le` на строке и числе) → атом `false` +
  warning `attr_type`. Исключений НЕТ;
- никакого I/O; `now` — только из `context.attrs['now']` (инжектированные часы).

### 1.2 Obligations — sealed, равенство по kind (идемпотентность типом)

```dart
sealed class Obligation {
  const Obligation();
  String get kind;                            // confirm | auditRead | reasonRequired | dualControl
  // == и hashCode — ПО kind: Set<Obligation> идемпотентен по построению
  // (два источника confirm → одна obligation; норматив 06 §5.2 шаг 6)
}
final class ConfirmObligation        extends Obligation { const ...; kind = 'confirm'; }
final class AuditReadObligation      extends Obligation { const ...; kind = 'auditRead'; }
final class ReasonRequiredObligation extends Obligation { const ...; kind = 'reasonRequired'; }
final class DualControlObligation    extends Obligation { const ...; kind = 'dualControl'; }
```

Полей у obligations в v1 НЕТ (расширять API сверх канона запрещено): параметры исполнения
(`required_count` dualControl, sensitivity auditRead) PEP берёт из СВОЕГО контекста —
`authz_approval.required_count` и `resource.attrs['sensitivity']` соответственно. Появление
поля = semver-событие контракта, не «удобный довесок».

Исполнители (контракт PEP, `06 §5.3`): confirm → UI/palette; auditRead → repository-слой ДО
выдачи данных; reasonRequired/dualControl → command-bus. **PEP, не умеющий исполнить
obligation, трактует её как deny** (fail-closed; contract-тест `PluginContractTests`).

### 1.3 Decision и перечень ветвей deny (закрытый)

```dart
enum Effect { allow, deny }

final class Decision {
  final Effect effect;
  final List<Obligation> obligations;         // отсортированы по kind (детерминизм);
                                              // при deny — ВСЕГДА пустой список
  final String reason;                        // ровно один из кодов таблицы ниже
  final DecisionTrace trace;                  // непустой и при allow (INV-AZ-9), и при deny
  // конструктор ассертит: effect==allow => trace.lines.isNotEmpty (INV-AZ-9 типом);
  //                        effect==deny  => obligations.isEmpty
}
```

**Перечень ветвей deny — закрытый, ровно четыре** (пятой не существует: deny-политик нет
by design, любой новый код причины = semver-событие контракта):

| Код | Шаг | Когда | Что в trace |
|:--|:--|:--|:--|
| `deny.cross_org` | 0 | `resource.orgId != null` И `!= subject.orgId` | одна строка: оба org_id; каталог/политики НЕ читались |
| `deny.no_such_ability` | 1 | ability нет в каталоге ИЛИ `status == orphaned` | ключ ability + факт orphaned (если он) с версией записи каталога |
| `deny.no_ability` | 3 | источников права нет (в т.ч. все delegation-рёбра мёртвые: истёкшие / отозванные / делегант потерял право) | перечень рассмотренных и отброшенных рёбер с причиной смерти каждого |
| `deny.condition` | 5 | источники были, но каждый погашен ложным allow-if | по источнику: какое условие погасило, warnings атомов |

`allow` — единственный код успеха. Reason при allow = `'allow'`.

Границы перечня: (а) «PEP не смог исполнить obligation → deny» — это ДЕНЬ НА СТОРОНЕ PEP
(его failure-таксономия, `PermissionFailure`), НЕ пятый reason PDP; (б) недоступность самого
PDP (нет снапшота, нет БД) — не Decision вовсе, а ошибка инфраструктуры уровнем выше;
fail-closed интерпретацию (`= deny`) делает вызывающий, INV-AZ-1.

### 1.4 DecisionTrace и trace-hash (Δ5)

```dart
final class DecisionTrace {
  final DecisionRef ref;                      // ULID решения; = authz_trace_ref в sys_audit_record
  final List<TraceLine> lines;                // сортировка (priority, id) — норматив
  final List<String> warnings;                // агрегат warnings всех PredicateOutcome
  String hash();                              // см. ниже
}
final class TraceLine {
  final String step;                          // 'source' | 'condition' | 'obligation' | 'deny'
  final String kind;                          // role | delegation | grant | policy | ability
  final String refId;                         // id записи-источника
  final int recordVersion;                    // версия записи на момент снапшота
  final int priority;                         // из authz_policy.priority; 0 для не-политик
  final bool? outcome;                        // исход условия (null для строк-фактов)
}
```

**Контракт `hash()` (детерминизм, property P2):**
`hash = SHA-256hex( CanonicalJson.encode(hashInput) )`, где `hashInput` = карта:
`{subject_id, subject_org, action, resource_type, resource_id, resource_org, effect,
reason, obligations: [kinds по алфавиту], lines: [{step, kind, refId, recordVersion,
priority, outcome} в порядке (priority, id)], warnings: [по алфавиту]}`.

- `CanonicalJson` — из `axioma_utils` (норматив P8.2, `research/10-P4-money-deep.md`):
  байтовая сортировка ключей, запрет дробей — переиспользование, НЕ вторая канонизация;
- в hashInput **НЕ входят**: `ref` (идентичность решения, не содержание), wall-clock,
  содержимое `attrs` целиком (входят только атрибуты, реально прочитанные предикатами, —
  через `outcome` строк). Иначе два вызова на одном входе дали бы разные хэши — красный P2;
- SHA-256 — `package:crypto` (уже в транзитивных зависимостях воркспейса; отдельного пина
  не требует — сверка на exec по `dart pub deps`).

### 1.5 `explain()` и TraceStore (Δ11)

```dart
abstract interface class Authz {
  Decision can(Subject subject, AbilityKey action, ResourceRef resource, AuthzContext ctx);
  List<Decision> canBatch(Subject s, List<(AbilityKey, ResourceRef)> pairs, AuthzContext ctx);
  AuthzExplanation explain(DecisionRef ref);
  Set<AbilityKey> effectiveAbilities(Subject s, AuthzContext ctx);
}
```

PDP безсостоятелен — traces для `explain()` живут не в нём, а в **TraceStore-порте**
(реализация в `axioma_authz`, хранение — от write-path: `sys_audit_record.authz_trace_ref`
уже пишется командным middleware P4.3; read-решения в store НЕ попадают — объём). Контракт:

- `explain(ref)` на известном ref → `AuthzExplanation` (человекочитаемый рендер lines:
  роли → ability → политика → предикат → вход; данные — из trace, НЕ из LLM);
- неизвестный/вычищенный ref → typed-ветка `ExplanationNotFound` (sealed), НЕ исключение;
- retention store = retention `sys_audit_record` (бессрочный, `06 §13.2`) — trace хранится
  в составе записи аудита, отдельная таблица не заводится.

### 1.6 `effectiveAbilities()` — семантика (Δ10)

Назначение — **видимость** (composition-gate `06 §6.1`, свёртка Serverpod-scopes), НЕ
авторизация. Норматив:

- возвращается множество ability, у которых в снапшоте subject есть ≥1 источник, чьи
  **subject/context-только** условия не дали `false` на переданном `ctx`;
- **resource-зависимые условия считаются потенциально-истинными** (optimistic): ресурс на
  этапе композиции ещё не выбран. Следствие: `a ∈ effectiveAbilities` НЕ влечёт
  `can(a, r) == allow` для конкретного r — финальная проверка ВСЕГДА `can()` на действии;
- обратное направление гарантируется: `a ∉ effectiveAbilities ⇒ ∀ r: can(a, r) == deny`
  (прятать можно только то, что не может быть разрешено ни на одном ресурсе) — это и есть
  согласованность с INV-AZ-4 (`visibility ⊆ PDP-allow` по множеству достижимых allow);
- правило корректности — зеркало RLS: **effective-множество ⊇ точного allow-множества**;
  сужение = ложно спрятанные кнопки, диагностируемые хуже, чем лишняя серая кнопка.

---

## 2. Алгоритм `can()` по шагам 0–7 — норматив + граничные случаи

Порядок шагов — норматив (`06 §5.2`), менять запрещён. Псевдокод — `BP §3` (актуален);
здесь — контрактная таблица «что происходит, если…» по каждому шагу.

| Шаг | Норматив | Граничные случаи («что происходит, если…») |
|:--|:--|:--|
| **0. Кросс-org** | `resource.orgId != null && resource.orgId != subject.orgId → deny('deny.cross_org')`. ДО каталога и политик (INV-AZ-2) | `orgId == null` (tax.rule, ref_*, regc.package) → шаг ПРОПУСКАЕТСЯ (RV-2 B1). Писать `resource.orgId ?? '' != subject.orgId` ЗАПРЕЩЕНО — молча отклонит все справочники. `orgId == ''` невозможна конструктивно (Δ8). `subject.orgId` всегда непуст (Δ8): multiOrg-пользователь = N независимых Subject, «сумма прав» невыразима |
| **1. Каталог** | нет ability ИЛИ `status == orphaned` → `deny('deny.no_such_ability')` | Опечатка в ключе = отсутствие в каталоге (каталог — единственный словарь; строковые литералы прав вне констант каталога запрещены дисциплиной `06 §3.4`). Деактивация модуля переводит его abilities в orphaned (НЕ delete) — решение по снапшотной версии каталога: гонка «деактивация во время вызова» разрешается версией снапшота, не чтением live-таблицы |
| **2. Источники** | из СНАПШОТА: роли (user_role активные по `[from,to)` на `now` из ctx) + delegation-рёбра + resource_grant | Delegation-ребро живо ⇔ ТРИ условия сразу: `now < expires_at` по монотонному анкеру (§3.6) ∧ `revoked_at == null` ∧ **делегант обладает правом «на сейчас»** (рецек RV-2 I1, в этом же вызове). Рецек делеганта смотрит ТОЛЬКО его роли/grants — ребро, чей делегант держит право только через ЧУЖОЕ делегирование, МЕРТВО (Δ9: запрет транзитивности не обходится рецеком). Делегированная РОЛЬ разворачивается в ТЕКУЩИЙ состав (не снапшот на момент делегирования). Будущедатированное назначение (`valid_from > now`) — не источник до наступления |
| **3. Пусто** | `sources.isEmpty → deny('deny.no_ability')` | «Рёбра были, но все мёртвые» — тоже сюда (не `deny.condition`): условия мёртвых рёбер не вычисляются, их причины смерти — в trace |
| **4. Условия** | `condition_axf` источника + все применимые `authz_policy` по `target_kind`: ability → источники этой ability; role → источники этой роли; resource_type → **ВСЕ** источники типа (RV-2 I6 — не сужать до read). ЛЮБОЕ ложное allow-if гасит источник; без живого условия — выживает | Ошибка/неизвестный атрибут в предикате = атом `false` + warning (тотальность, §1.1) — источник гаснет, вызов НЕ падает. Политика с `target_kind: role` на роль, которой у subject нет, — не применима ни к одному источнику (не гасит ничего). Условия вычисляются на ВСЕХ источниках (не short-circuit по первому выжившему): trace обязан нести полную картину (INV-AZ-9), а порядок источников не должен влиять на warnings (P3) |
| **5. Никто не выжил** | `deny('deny.condition')` | В trace — по КАЖДОМУ источнику погасившее условие и его warnings (иначе `explain()` не ответит «почему») |
| **6. Obligations** | объединение по применимым obligation-политикам с истинным условием; идемпотентно (Set по kind, §1.2) | Пример канона: confirm несёт условие `!context.confirmation_present` (RV-2 N1 — второй вызов с `=true` obligation не эмитит). **Δ1 (fail-closed в сторону строгости):** obligation-предикат, чьё вычисление дало warning И итог `false`, ПРИКРЕПЛЯЕТ obligation (+ warning в trace). Направление: allow-if при сомнении ГАСИТ (меньше прав), obligation-предикат при сомнении ТРЕБУЕТ (больше контроля) — «сомнительный» атрибут не может молча снять dualControl. Чистое `false` без warning — не эмитится (штатная ветка N1) |
| **7. Allow** | `allow + obligations + trace` (шаги 2–6 с версиями записей; строки (priority, id)) | Перестановочная инвариантность: permutация политик/ролей не меняет effect/obligations (P3). Trace непуст по построению (конструктор Decision, §1.3) |

**`canBatch(s, pairs, ctx)`:** ОДИН снапшот-lookup + один subject/context-каркас AttrBag;
цикл по парам достраивает только resource-часть. Каждая пара проходит шаг 0 независимо
(пары с разными orgId — легальный вход). Порядок результатов == порядку пар. Вызов `can()`
N раз с пере-резолвом снапшота запрещён (бюджет §6 достигается амортизацией).

**Детерминизм вызова:** единственный источник времени — `ctx.attrs['now']`; `DateTime.now()`
внутри PDP запрещён (ломает P2 и тестируемость). Два вызова на одном входе и одном снапшоте →
идентичные Decision и trace-hash.

---

## 3. Снапшот-кэш и модель адресной инвалидации

### 3.1 Структуры (эталон — `BP §4`, уточнения нормативом)

`CompiledSnapshot` per `(orgId, userId, version)`: `effectiveAbilities:
Map<AbilityKey, List<SourceEntry>>` + `obligationsIndex` + `version` + **`delegantIds:
Set<String>`** (уточнение: снапшот ЯВНО хранит делегантов своих живых рёбер — нужно
инвалидации §3.4 и рецеку без повторного I/O). Subject-константы предикатов свёрнуты при
компиляции; resource-зависимое — вычисляется на `can()`.

### 3.2 Версии и resolve

`RulesVersionIndex` — зеркало `authz_rules_version`: per-subject счётчик + org-счётчик
(только глобальные изменения). Резолв:
`v = max(orgVersion(org), subjectVersion(org, user))`; кэш-хит ⇔ `hit.version >= v`.
Счётчики монотонны; версия снапшота = v на момент начала компиляции (компиляция читает
данные ОДНОЙ транзакцией чтения — иначе снапшот может собрать «половину» мутации).

### 3.3 Матрица бампов — модель инвалидации (кого бампаем при каком изменении)

**Бамп выполняется В ТОЙ ЖЕ транзакции, что мутация** (гарантия когерентности: следующий
`can()` видит новую версию, смена ролей видна ≤ 1 транзакции, TTL-окна привилегий нет —
кэш с TTL запрещён нормативом item'а). Матрица — закрытая; новая authz-мутация без строки
здесь = дефект ревью:

| Мутация | Кого bump | Почему так узко |
|:--|:--|:--|
| `authz_role` / `authz_role_ability` (состав, условия, archive) | всех носителей роли: `user_role.role_id == X` с активным ИЛИ будущим `[from,to)` | будущедатированные включаются — дешевле бампнуть сейчас, чем планировать бамп на дату co-активации |
| `authz_user_role` (назначение/отзыв/правка дат) | этого пользователя | |
| `authz_delegation` (выдача/отзыв/продление) | **делегата И делеганта** | делегат — очевидно; делегант — потому что его снапшот держит `delegantIds`-зависимости ЧУЖИХ снапшотов? Нет: делегант бампается, чтобы его сигнал-карточки/effectiveAbilities пересчитались консистентно И чтобы транзитивное замыкание §3.4 имело единый инвариант «мутация метит обе стороны ребра» |
| `authz_resource_grant` (выдача/отзыв/истечение validTo) | `subject_user_id` гранта | |
| `authz_policy` c `org_id` (кастомная политика org) | org-счётчик этого org | политика применима потенциально ко всем субъектам org |
| `authz_policy` c `org_id == NULL` (поставка SDK/модуля) | org-счётчик КАЖДОГО org при активации/апгрейде модуля (момент регистрации каталога) | меняется только деплоем/активацией — редкое событие, шторм допустим |
| `authz_ability` (регистрация/orphaned при деактивации модуля) | org-счётчик затронутых org | меняет каталог — шаг 1 |
| `org_setting` по ключу, входящему в словарь `subject.org.*` (`06 §4.2`) | org-счётчик (Δ7) | org-атрибуты скомпилированы в снапшот (§3.5); запись НЕсловарного ключа НЕ бампает |
| `authz_sod_rule`, `authz_role_review`, `authz_approval`, `authz_read_audit` | **никого** | не участвуют в решении PDP: SoD — гейт сохранения/назначения; approval — состояние PEP (dualControl сверяет command-bus по таблице); аудит — сток |

Снапшоты НЕзатронутых субъектов не перекомпилируются — property P9 проверяет СЧЁТЧИКОМ
компиляций, не косвенно.

### 3.4 Рекурсия делегирования (Δ6)

Бамп субъекта S обязан долететь до всех, чьи снапшоты зависят от прав S — т.е. до его
делегатов (рецек RV-2 I1: снапшот делегата содержит вердикт «делегант обладает правом»).
Норматив — **транзитивное замыкание push-модели**:

```
bumpSubjects(org, seeds, cause):
  frontier = seeds; visited = {}
  while frontier not empty:
    u = pop(frontier); if u in visited: continue; visited += u
    version[org, u] += 1                     # в той же транзакции, что мутация
    frontier += { d.toUserId | d ∈ активные делегирования FROM u }   # рёбра ОТ бампнутого
  записать все visited в authz_rules_version (одним batch-UPSERT'ом)
```

- глубина ≤ 1 by design (ре-делегирование запрещено, Δ9 — ребро от «делегата-только»
  мертво), но алгоритм НОРМАТИВНО пишется с visited-set и очередью: защита от будущего
  снятия запрета и от циклов в грязных данных (A делегировал B, B делегировал A — легально:
  два независимых ребра разных abilities);
- «активные» рёбра фронтира = `revoked_at IS NULL ∧ expires_at > now` — истёкшие не тянут
  замыкание (их делегаты и так получат deny рецеком);
- сложность: O(затронутые), не O(org) — анти-кэш-шторм (RV-2 I2) сохраняется.

### 3.5 Org-атрибуты `subject.org.*` (Δ7, AZ8)

Горячий путь `can()` **не делает I/O** (иначе p99 §6 недостижим). Значения `subject.org.*`
(напр. `ai_tier3_enabled`, `sod_enforcement`) читаются из `org_setting` НА КОМПИЛЯЦИИ
снапшота и сворачиваются как константы org-уровня (общие для всех субъектов org — компилятор
кэширует org-слой между субъектами). Свежесть гарантирует строка матрицы §3.3: запись
словарного ключа → bumpOrg → перекомпиляция. PEP These значения в `subject.attrs` НЕ кладёт
(источник один — снапшот; двойная поставка = расхождение).

### 3.6 Монотонный анкер часов (INV-AZ-5)

`expires_at` делегирований сравнивается НЕ с wall-clock, а с монотонным анкером:
`anchor = max(последний известный анкер, лицензионный маркер, метка последнего sync,
ctx.now)` — анкер только растёт, персистится в `sys_setting` (ключ вне словаря политик —
бампов не порождает). Перевод часов назад не воскрешает истёкшее делегирование: `can()`
берёт `effective_now = max(ctx.now, anchor)` для сравнения с `expires_at`. В тестах анкер
и часы инжектируются раздельно (вектор «часы назад» тривиален).

### 3.7 Конкурентность кэша

- `resolve()` — lock-free чтение immutable-снапшота; гонка «resolve во время бампа»
  безопасна: устаревший снапшот отсечётся сравнением версии при СЛЕДУЮЩЕМ resolve, а
  текущий вызов работает на консистентном (хоть и предыдущем) снапшоте — это штатно,
  граница когерентности = транзакция мутации (§3.3), а не мгновенная межпоточная видимость;
- двойная компиляция одного `(org, user)` двумя изоляторами — допустима (результат
  детерминирован и идентичен), single-flight — опциональная оптимизация, НЕ норматив;
- `warmUp(subjects)` — прогрев активных сессий после старта/бампа org (kernel-FSM стадия
  готовности, P4.3) — обязателен перед снятием p99 (§6).

---

## 4. Контракт RLS-компилятора и CI-diff-гейта

### 4.1 Единица компиляции и свёртка

Единица генерации = `(tenant-таблица, команда)`. Предикат политики может ссылаться ТОЛЬКО
на колонки строки + два GUC (§4.3) — membership-EXISTS, роли, делегационная динамика,
лимиты сумм, ai_tier, каналы в RLS НЕ компилируются (остаются PDP; перф-правила cookbook
§2.5 + prior art «RLS = tenant/видимость, PDP = полные права»).

Свёртка resource-scope (`BP §5`, норматив): `scope(table, cmd) = OR по ВСЕМ компилируемым
источникам org-конфигурации` (ownership `created_by`, `cost_center`, статусный гейт
`state IN (...)`); среди дизъюнктов есть безусловный источник → `scope = TRUE` → политика
НЕ генерится (остаётся только tenant). **Правило корректности: RLS-allow ⊇ PDP-allow** —
свёртка расширяет, НИКОГДА не сужает (сужение = ложные отказы, диагностируемые хуже утечек).
Scope-политика глобальна для таблицы (не per-subject): субъектность выражается только
через GUC-сравнения в дизъюнктах.

### 4.2 Канонический вывод (Δ2, Δ3)

Эталонный шаблон per tenant-таблица (порядок стейтментов нормативен):

```sql
ALTER TABLE doc_document ENABLE ROW LEVEL SECURITY;
ALTER TABLE doc_document FORCE ROW LEVEL SECURITY;      -- RV-2 I8: без FORCE owner обходит RLS молча
-- 1) tenant: RESTRICTIVE (AND), USING + WITH CHECK, явный TO
CREATE POLICY axg_tenant ON doc_document AS RESTRICTIVE
  TO axioma_app
  USING      (org_id = current_setting('axioma.org_id', true))
  WITH CHECK (org_id = current_setting('axioma.org_id', true));
-- 2) resource-scope per команда: PERMISSIVE, только если scope != TRUE
CREATE POLICY axg_scope_select ON doc_document AS PERMISSIVE FOR SELECT
  TO axioma_app
  USING (created_by = current_setting('axioma.user_id', true) OR cost_center = '<из политики>');
-- INSERT-scope: только WITH CHECK; UPDATE-scope: USING + WITH CHECK; DELETE-scope: только USING
```

Нормативы вывода:

- **GUC-имена — `axioma.org_id` / `axioma.user_id`** (канон `06 §6.4`). `app.org_id` /
  `app.subject_id` из RAG-cookbook — терминология источников, НЕ канона (Δ2, ловушка Т-9);
- **имена политик**: `axg_tenant`, `axg_scope_<cmd>` (детерминированный ключ diff-гейта;
  `az_<table>_<cmd>` cookbook'а не используется). Рантайм-сторож:
  `SELECT count(*) FROM pg_policies WHERE schemaname='public' AND policyname NOT LIKE 'axg\_%'`
  == 0 — контракт-тест;
- **без каста `::uuid`** (Δ3): id-колонки схемы — ULID = `text` (`BP §1`), сравнение
  text=text. `NULLIF(...,'')`-страховка cookbook'а нужна только при касте к uuid — здесь
  НЕ нужна: незаданный GUC → NULL → сравнение = NULL → строка невидима; пустая строка в
  GUC → `'' = org_id` → false → невидима. Оба пути fail-closed без ошибки запроса;
- tenant-политика ОБЯЗАНА нести и `WITH CHECK` (без него INSERT чужого `org_id` пройдёт);
- детерминизм эмиссии: сортировка `(table, policyname)`, стабильный pretty-print, никаких
  timestamp'ов в выводе; хелпер-функции в v1 НЕ генерятся (прямые выражения; если появятся —
  только `LANGUAGE sql STABLE`, инлайнящиеся);
- перф-дисциплина USING (из cookbook §2.5, норматив компилятора): только
  колонка-предикаты и GUC-касты; коррелированные подзапросы, plpgsql/VOLATILE-функции,
  не-LEAKPROOF функциональные индексы — запрещены к эмиссии by construction (компилятор
  физически не умеет их генерить — это свойство IR, не ревью).

### 4.3 Сессионный контекст (двухролевой контур)

- установка: `SELECT set_config('axioma.org_id', $1, true), set_config('axioma.user_id', $2, true)`
  bind-параметрами ВНУТРИ явной транзакции (`runTx`); `is_local: true` = transaction-local —
  единственный безопасный режим под пулом (PgBouncer transaction-mode; verified
  `RAG-P2-sp12-rls.md` §Adversarial №1/№4). `SET LOCAL` вне транзакции — no-op с WARNING
  (молча пустой результат) — ловится тестом R6;
- роли: `axioma_app` — NOSUPERUSER, NOBYPASSRLS, НЕ владелец таблиц (FORCE закрывает только
  owner-обход; superuser/BYPASSRLS не ловятся никогда — оба свойства обязательны);
  `axioma_admin` — сидинг/baseline. EXPLAIN и перф-замеры — только под `axioma_app`;
- `current_setting(..., true)` (missing_ok) — двухаргументная форма всюду; одноаргументная
  бросает ошибку на весь запрос (допустима только в тестах, где «нет контекста» = баг).

### 4.4 CI-diff-гейт (INV-AZ-6; `bin/rls_ci_diff.dart`, exit-контракт)

Двухшаговая сверка «дамп-с-дампом» (сырой SQL не сравнивается — PG нормализует выражения):

```
1. компилятор → expected.sql (детерминированный вывод §4.2); diff с закоммиченным
   эталоном policies/generated.sql               → расхождение: exit 1 «дрейф компилятора/спеки»
2. expected.sql → чистая эталонная БД; живая БД и эталонная: снять
   SELECT schemaname, tablename, policyname, permissive, roles, cmd,
          COALESCE(qual,''), COALESCE(with_check,'')
   FROM pg_policies ORDER BY schemaname, tablename, cmd, policyname
   (обе стороны нормализованы САМИМ PG);  diff    → расхождение: exit 1
3. сторож: политика вне 'axg\_%' в живой БД       → exit 1
0 расхождений → exit 0
```

Гейт **двусторонний**: рукописная политика ломает (R3), удалённая сгенерированная —
ломает (R4). Отчёт при падении — минимальный diff (какая политика, какое поле). Гейт —
обязательный CI-lane пакета (PG-сервис в job); его самопроверка — мутационная матрица §9.

---

## 5. Формальное property PDP↔RLS (Δ4)

Модель — **направленные включения, НЕ равенство множеств** (`setEquals` cookbook §2.3
противоречит правилу RLS-allow ⊇ PDP-allow — ловушка Т-17):

**Для всех** `(s, t, r)` — субъект из корпуса, tenant-таблица, строка `r ∈ rows(t)`:

```
(E1)  PDP.can(s, '<type(t)>.read', ref(r), ctx).effect == allow   ⇒  r ∈ RLS_SELECT(s, t)
(E2)  r ∉ RLS_SELECT(s, t)                                        ⇒  PDP-эффект == deny
(E3)  r.org_id != s.orgId                                         ⇒  r ∉ RLS_SELECT(s, t)
                                                                     (даже при замоканном PDP-allow)
(E4)  для мутаций m ∈ {INSERT, UPDATE(cross-org перенос), UPDATE(своя)}:
      PDP.deny(m)  ⇒ RLS-исход ∈ {0 rows, 42501}  — «RLS не мягче PDP на write-path
      компилируемого подмножества»; PDP.allow(m) ⇒ операция проходит под axioma_app
(E5)  направленность НЕ-эквивалентности: существует вектор (лимит суммы: subject-атрибут,
      некомпилируемый), где r ∈ RLS_SELECT(s,t) при PDP.deny — это НЕ ошибка (тест R8
      фиксирует штатность суперсета)
```

где `RLS_SELECT(s, t)` = множество id из `SELECT id FROM t` под ролью `axioma_app` в
транзакции с `set_config('axioma.org_id', s.orgId, true)` + `set_config('axioma.user_id',
s.id, true)`; PDP — **тот же движок, что бенчмарк SP-13** (path-dependency; иначе спайки
доказывают разные вещи).

**Корпус (генератор, seed фиксирован):** 2 org × ~500 строк/таблицу (owner / cost_center /
state варьирует `Random(seed)`), ~40 субъектов (builtin-подобные роли + условные источники +
делегирования глубины 1 + grants); контрпример печатается минимальным: `(s, r, оба вердикта,
trace PDP, seed)`.

**Обязательные направленные фикстуры** (сверх random; имена GUC — канонические `axioma.*`):
1. GUC не выставлен → RLS: 0 строк (не ошибка); PDP: deny — совпадение по deny-by-default;
2. кросс-org строка → deny обеих линий (E3);
3. пустая строка в GUC → 0 строк, не ERROR (Δ3 — без NULLIF, text-сравнение);
4. write-мутации E4 (в т.ч. UPDATE, переносящий строку в чужой org: USING проходит,
   WITH CHECK — нет → 42501);
5. вектор E5 (лимит суммы) — «суперсет штатен»;
6. временны́х политик в компилируемом подмножестве v1 НЕТ → логическое время в RLS-контур
   не прокидывается; появление времени в подмножестве = ре-дизайн гейта (запись здесь —
   чтобы расширение не прошло молча).

Property обязано выполняться на КАЖДОМ состоянии, достижимом мутациями конфигурации:
suite гоняет E1–E4 также ПОСЛЕ каждой из мутаций §9 (M-серия) — красность соответствующего
теста и есть доказательство, что проверка живая.

---

## 6. Бюджеты p99 и способ замера

Бюджеты (`06 §5.5`, заморожены; недостижимость = эскалация в план, НЕ правка канона):

| Метрика | Бюджет | Метод замера (норматив) |
|:--|:--|:--|
| `can()` по прогретому снапшоту | **p99 < 1 мс** | 10k решений на датасете 50 ролей × 500 политик × 100 users (seed `0xA210`), смесь ~50/50 allow/deny; `Stopwatch.elapsedMicroseconds` НА КАЖДЫЙ вызов; сортировка сэмплов → p50/p95/p99/max |
| `canBatch()` ~200 пар | **p99 < 10 мс** | 50 повторов × 200 пар; сэмпл = длительность пачки |
| Компиляция снапшота | **p99 < 50 мс** | 100 субъектов, каждый — отдельный сэмпл |
| Адресная инвалидация | мутация роли инвалидирует ТОЛЬКО носителей | счётчик перекомпиляций (P9) + p99 незатронутых не деградирует после бампа |

Методика (обязательные условия валидного замера — иначе числа фиктивны):

1. прогрев: `warmUp` всех субъектов + 2k холостых решений (JIT);
2. **два прогона: JIT (`dart run`) и AOT (`dart compile exe`); критерий принимается ПО AOT**
   (продуктовый standalone-контур — AOT);
3. `benchmark_harness` для перцентилей непригоден (среднее по 10 — Т-10): перцентили только
   по индивидуальным сэмплам, свой раннер;
4. вывод — `results.json` (машинный) + таблица p50/p95/p99/max в отчёте, с якорем дерева;
5. p99 не сходится при p50 ≪ 1 мс → смотреть АЛЛОКАЦИИ горячего пути (GC-паузы в хвосте),
   не «оптимизировать алгоритм»: `can()` по снапшоту не создаёт промежуточных списков,
   trace-строки — слим-записи по предкомпилированным entry, `hash()` — по требованию.

Где живёт замер: спайк — `spikes/sp13_pdp_latency/bin/bench.dart` (вердикт SP-13); продукт —
раннер переезжает в `packages/axioma_authz/benchmark/` тем же кодом. Бенч НЕ гейтит обычный
CI (шум shared-раннеров) — прогоняется на закрытии P5.5 и вручную; p99-числа входят в
Completion Notes P5.5 с якорем дерева (Validation P5.5 уже требует «печатает p99 ≤ бюджета,
иначе Known Deviations с числом»). Feasibility-вердикт бюджетов — SP-13 (P2.13): если P5.5
исполняется до закрытия P2.13, бенч-лейн обязателен в самом P5.5 (if-then уже в Code
Guidance P5.5).

---

## 7. Формальные свойства P1–P9 (генераторы kiri_check; fallback — seeded `Random`)

Все генераторы — с фиксированным seed в логе; kiri_check `^1.3.1` ([UNVERIFIED] точные
имена stateful-API — держатель exec, прецедент research/22 §7); не взлетит — свой
`Random(seed)` + фабрики, shrink не обязателен (печатать seed + полный вход).

| # | Свойство | Формулировка |
|:--|:--|:--|
| P1 | Deny-by-default | для всех (s, a ∉ каталог): reason == `deny.no_such_ability`; для всех (s, a ∈ каталог, источников нет): `deny.no_ability`. Генератор: случайные ключи вне каталога + субъекты без назначений |
| P2 | Детерминизм | для всех валидных (s, a, r, ctx): два вызова `can()` на одном снапшоте → идентичные Decision (value-равенство) и trace-hash. Генератор: полный случайный вход |
| P3 | Перестановочность | для всех входов и перестановок π списка политик/ролей конфигурации: effect и obligations инвариантны; trace отличается максимум порядком строк ДО сортировки (после (priority,id)-сортировки — идентичен) |
| P4 | Кросс-org / глобальные | для всех (s, r: r.orgId ∉ {null, s.orgId}): `deny.cross_org`, включая instance_admin; для всех (s, r: r.orgId == null) с живым источником: НЕ отклоняется шагом 0 |
| P5 | Делегирование | для всех цепочек grant→expire/revoke: после события — deny в следующем вызове; отзыв права у делеганта → deny у делегата В ТОМ ЖЕ вызове (без отзыва ребра); перевод часов назад (ctx.now < anchor) → не воскрешает. Генератор: stateful-последовательность команд {delegate, revoke, expire, revokeDelegantRole, clockBack} |
| P6 | Монотонность отзыва | для всех конфигураций и удалений одного источника права: ничей deny не превращается в allow (обратная монотонность: права только уменьшаются) |
| P7 | Fail-closed предикатов | для всех предикатов с отсутствующим/битым атрибутом (fuzz по AttrBag): атом false + warning в trace, исключений нет; для obligation-предикатов — Δ1: warning ⇒ obligation прикреплена |
| P8 | Trace-полнота | для всех allow: trace содержит ≥1 строку источника (role/delegation/grant) и все вычисленные условия; для всех deny: trace непуст и несёт причину ветки (§1.3) |
| P9 | Кэш-когерентность | для всех мутаций из матрицы §3.3: следующий `can()` затронутого субъекта видит новую версию; счётчик компиляций незатронутых == 0; для строк «никого» — счётчик == 0 у всех |

Golden-векторы G1–G18 — дословно `briefs/SP-12-13-PDP.md §7.3` (не сокращать; файл
`golden_vectors.json` переезжает из спайка в пакет без правок). RLS-контур: R1–R8
(brief §7.4) + мутационная матрица §9.

---

## 8. Ловушки реализации (каждая — с механизмом отлова)

| # | Ловушка | Чем ловится |
|:--|:--|:--|
| Т-1 | Шаг 0 через `resource.orgId ?? '' != subject.orgId` — молча отклоняет ВСЕ глобальные справочники | golden G7 + property P4; конструктивный запрет `orgId == ''` (Δ8) делает паттерн бессмысленным |
| Т-2 | `ai_tier = null` для человека → ai-гейт политикой гасит ЧЕЛОВЕКА (fail-closed не туда) | тип `int aiTier` (non-nullable) + golden G12 |
| Т-3 | Tenant-политика PERMISSIVE — PG OR-ит permissive-политики, scope-политика открывает кросс-org | мутация M2 → красный R2/E3 |
| Т-4 | Нет `FORCE ROW LEVEL SECURITY` — owner обходит RLS, тесты ложно-зелёные | мутация M1 → красный R5; двухролевой харнесс (EXPLAIN/замеры только под `axioma_app`) |
| Т-5 | Tenant-политика без `WITH CHECK` — INSERT чужого org_id проходит | мутация M3 → красный R7/E4 |
| Т-6 | `SET` без LOCAL / `set_config(...,false)` — GUC протекает через пул на чужой запрос; `SET LOCAL` вне транзакции — no-op с WARNING (молча пусто) | R6 + контракт `withOrgContext` (установка только внутри `runTx`); грep по кодовой базе на `set_config` c `false` |
| Т-7 | `current_setting` без missing_ok — ошибка на весь запрос вместо fail-closed невидимости | R6 (0 строк, не ошибка); рендер-golden компилятора (двухаргументная форма зашита в шаблон) |
| Т-8 | Каст `::uuid` из cookbook — id у нас ULID/text; каст падает на ULID-строке | Δ3; рендер-golden канонического SQL (каста нет) |
| Т-9 | GUC-имена `app.*` из cookbook вместо канонических `axioma.*` — политика и PEP смотрят в разные ключи → всё невидимо | Δ2; рендер-golden + фикстура №1 (§5) упадёт на несовпадении имён |
| Т-10 | p99 из `benchmark_harness` (среднее по 10) — перцентиль фиктивен | методика §6 (индивидуальные сэмплы); ревью отчёта: есть ли p50/p95/p99/max и AOT-колонка |
| Т-11 | Снапшот состава делегированной роли на момент делегирования — состав меняется, делегированный набор «замерзает» | golden G13/G14 + P5 (изменение состава роли → делегат видит ТЕКУЩИЙ состав) |
| Т-12 | `target_kind: resource_type` «улучшен» до only-read — политика перестаёт гасить write-ability типа | property-вектор I6: resource_type-политика с ложным allow-if гасит и `X.update` |
| Т-13 | Obligations не идемпотентны (List с дубликатами) — UI просит confirm дважды | равенство по kind (Δ-тип §1.2) + golden G9/G10 |
| Т-14 | Org-широкий bump на любую authz-мутацию — кэш-шторм, p99 хвост | P9 (счётчик компиляций незатронутых == 0) + бенч-сценарий инвалидации §6 |
| Т-15 | Obligation-предикат с missing-атрибутом молча роняет obligation (allow без dualControl) | Δ1 + P7 (warning ⇒ прикреплена); направленный вектор: policy dualControl на `amount_minor`, ресурс без атрибута |
| Т-16 | Trace-hash включает `ref`/wall-clock — детерминизм P2 красный «иногда» (флак) | контракт hashInput §1.4 (закрытый перечень полей) + P2 |
| Т-17 | Эквивалентность PDP↔RLS проверена как `setEquals` — красный на ЛЮБОМ некомпилируемом условии, тест «чинят» ослаблением | Δ4: включения E1/E2 + направленный R8/E5 («суперсет штатен») |
| Т-18 | Рецек делеганта принимает делегирование как источник права делеганта — транзитивность через чёрный ход | Δ9 + направленный вектор: цепочка A→B→C, у C deny |
| Т-19 | `DateTime.now()` внутри PDP/сравнение `expires_at` с wall-clock — невоспроизводимые тесты, часы назад воскрешают права | грeп `DateTime.now` по пакету (Validation P5.5) + P5 (clockBack) + анкер §3.6 |
| Т-20 | Компиляция снапшота читает таблицы несколькими транзакциями — снапшот видит «половину» мутации | норматив §3.2 (одна read-транзакция) + stateful-тест: конкурентная мутация во время компиляции не даёт смешанного снапшота |

---

## 9. Мутационная матрица (анти-самообман: намеренная поломка ⇒ красный тест)

Норматив приёмки P5.5: каждая мутация из таблицы вносится НАМЕРЕННО (в тестовой копии
конфигурации/схемы), suite прогоняется, указанный тест ОБЯЗАН стать красным; зелёный suite
под мутацией = дефект suite, item не закрывается. Это исполняет требование Code Guidance
item'а («способ проверки, при котором намеренная поломка делает тесты красными»).

| M# | Намеренная поломка | Обязан покраснеть |
|:--|:--|:--|
| M1 | Снять `FORCE ROW LEVEL SECURITY` с tenant-таблицы | R5 (под owner-ролью строки перестают резаться) |
| M2 | Tenant-политика → PERMISSIVE | R2 / E3 (кросс-org строки становятся видимы при scope-политике) |
| M3 | Убрать `WITH CHECK` у tenant-политики | R7 / E4 (INSERT чужого org_id проходит) |
| M4 | Шаг 0 через `?? ''` | G7 + P4 (глобальный ресурс отклонён) |
| M5 | Кэш с TTL вместо версионной инвалидации | P9 (мутация → следующий can() видит старую версию в TTL-окне) |
| M6 | Bump org-счётчика вместо адресного | P9-счётчик (незатронутые перекомпилированы ≠ 0) + бенч-инвалидация |
| M7 | Рукописная `CREATE POLICY hand_made` в живой БД | R3 / CI-diff exit 1 |
| M8 | DROP сгенерированной политики | R4 / CI-diff exit 1 |
| M9 | Пустой trace при allow | конструктор Decision (assert INV-AZ-9) + P8 |
| M10 | Обход рецека делеганта (ребро живо ⇒ источник) | G14 + P5 (отзыв роли делеганта не гасит делегата) |
| M11 | Obligation-предикат: warning ⇒ не прикреплять (снять Δ1) | P7-ветка obligations + направленный вектор Т-15 |
| M12 | Имена GUC в PEP → `app.*` при политиках на `axioma.*` | фикстура №1 §5 (всё невидимо → E1 красный на allow-векторах) |

---

## 10. Дельты к блюпринту/cookbook — конечный список (норматив для P5.5)

| Δ | Что | Основание |
|:--|:--|:--|
| Δ1 | Obligation-предикат, давший warning при вычислении (missing/битый атрибут) и итог false, ПРИКРЕПЛЯЕТ obligation (+ warning в trace). Чистое false — не эмитится | Закрытие неопределённого каноном случая на уровне спеки: fail-closed направлен в сторону БОЛЬШЕЙ строгости (obligations только ограничивают; молча упавший dualControl = эскалация привилегий). Атомная семантика канона (`false + warning`) не тронута |
| Δ2 | Нормализация имён: GUC `axioma.org_id`/`axioma.user_id` (канон 06 §6.4), политики `axg_tenant`/`axg_scope_<cmd>`, сторож `NOT LIKE 'axg\_%'` | Cookbook (`app.*`, `az_*`) — терминология источников спайка; канон однозначен, двух схем имён быть не должно |
| Δ3 | Без каста `::uuid` и без `NULLIF`: ULID = text, text-сравнение fail-closed на NULL и на пустой строке | `BP §1` (ULID = text()); NULLIF-страховка cookbook защищала от падения каста — каста нет |
| Δ4 | Property PDP↔RLS — направленные включения E1/E2 (+E3–E5), НЕ `setEquals` | Правило RLS-allow ⊇ PDP-allow (канон 06 §6.4); equality-тест cookbook §2.3 ему противоречит |
| Δ5 | Контракт trace-hash: SHA-256 поверх `CanonicalJson` (axioma_utils, норматив P8.2) закрытого hashInput; `ref` и wall-clock исключены | Детерминизм P2 машинно; переиспользование канонизации волны вместо второй |
| Δ6 | Адресная инвалидация — транзитивное замыкание bump'а по активным delegation-рёбрам ОТ бампнутых субъектов (visited-set, batch-UPSERT, в транзакции мутации) | «Рекурсия делегирования» инвалидации: без замыкания отзыв роли делеганта не долетает до снапшота делегата (рецек читает снапшот, не live-таблицы) |
| Δ7 | `subject.org.*` компилируются в снапшот (org-слой, общий для субъектов org); запись словарного ключа `org_setting` → bumpOrg; PEP эти атрибуты НЕ поставляет | Ноль I/O в горячем пути (бюджет p99 §6) при сохранении когерентности §3.3 |
| Δ8 | Двухэтажные ошибки: `ArgumentError` в конструкторах типов (пустые id/orgId/type, `orgId == ''`); `can()` тотален | Единый стиль волны (research/22 §1); конструктивно закрывает класс багов Т-1 |
| Δ9 | Delegation-ребро, чей делегант держит право ТОЛЬКО через другое делегирование, — мёртвое (рецек смотрит роли/grants делеганта) | Запрет транзитивности v1 (06 §7.4) иначе обходится каскадом рёбер |
| Δ10 | Семантика `effectiveAbilities`: subject/context-статическая оценка, resource-зависимые условия optimistic; гарантируется только «∉ ⇒ всегда deny» | Композиция экрана без ресурса; сужение = ложно спрятанный UI (зеркало правила RLS) |
| Δ11 | `explain()`: TraceStore-порт поверх `sys_audit_record` (write-решения), typed `ExplanationNotFound` на неизвестный ref; отдельная таблица трейсов не заводится | PDP безсостоятелен; retention наследуется от аудита (06 §13.2) |

Δ1–Δ11 — уровень кодовой спецификации (P8-мандат «финальная строгость»); решений канона
(D42, инварианты INV-AZ-1..10, бюджеты, шаги 0–7) ни одна дельта не меняет.

---

## 11. Открытые остатки и держатели

| Остаток | Держатель |
|:--|:--|
| OQ-2 — размещение AXF-evaluator'а (`axioma_expr` #17 vs utils); до вердикта evaluator не реализуется нигде | P1.10 (ADR-раунд #2); P5.5 подставляет import-пути по вердикту |
| [UNVERIFIED] точные имена stateful-API kiri_check 1.3.1 (property P5/P9/Т-20) | exec P2.13/P5.5 (fallback — seeded Random, §7) |
| Feasibility бюджетов p99 (§6) — спайком не доказана (P2.13 не закрыт) | P2.13 (SP-13); при недостижимости — эскалация в план, канон не правится |
| Пин `crypto` для SHA-256 (§1.4) — транзитивная зависимость, отдельный пин не заводился | exec P5.5: `dart pub deps` + при отсутствии — добавить пин обычным порядком P1.2 |
| Величина деградации generic plan с GUC-предикатом (prepared statements) | SP-12 (P2.12) — замер в спайке (`RAG-P2-sp12-rls.md §4`) |
