---
type: workflow
project: AiFina
created: 2026-06-11
updated: 2026-06-11
---

# Консолидация данных из AiResto

> AiFina — принимающая сторона sync-контракта (зафиксирован в [[API_Endpoints (AiResto)]], зеркало в `API_Endpoints (AiFina)`). Здесь — бизнес-процесс глазами владельца сети.

## Поток

```mermaid
sequenceDiagram
    participant T as Точка AiResto (SyncQueue)
    participant API as AiFina /sync/batch
    participant INB as sync_inbox
    participant J as Журнал (axioma_finance)
    participant D as Дашборд владельца

    T->>API: POST batch [payment.closed, shift.closed]
    API->>API: device key точки + schemaVersion (N, N-1)
    API->>INB: запись с UNIQUE idempotency_key
    INB-->>API: дубль? → duplicates[]
    API-->>T: {accepted, duplicates, rejected}
    INB->>J: маппинг payment.closed → доход по точке (auto-post или draft — настройка)
    J->>D: выручка точки в реальном времени
```

## Правила маппинга

| Событие точки | Результат в AiFina |
|:---|:---|
| `payment.closed` | Доход по точке: статья «Выручка», аналитика point_id, способ оплаты; возвраты — той же схемой с отрицательной суммой/refundRef → сторно-паттерн |
| `shift.closed` | Итог смены: сверка суммы оплат смены с проводками; расхождение → инцидент владельцу |
| `order.archived` | Статистика (средний чек, ТОП блюд) — не финансовый след |

- Режим постинга — настройка организации: **auto-post** (выручка сразу в журнале; default для bundle-клиентов) или **draft** (бухгалтер подтверждает пакетно).
- Идемпотентность абсолютна: повторная доставка батча не создаёт вторых операций (UNIQUE idempotency_key в sync_inbox).
- `rejected` (устаревшая схема, неизвестная точка) — тревога администратору, данные не теряются (точка хранит очередь).

## Сценарии владельца

- «Сколько сегодня сделала точка на Ленина?» — дашборд/AI Tier 0, данные с задержкой ≤ минуты при онлайн-точке.
- Точка молчит N часов в рабочее время → push владельцу (возможно, точка офлайн — это штатно, но видимость нужна).
- Сеть: консолидированный P&L по точкам, сравнение точек, динамика среднего чека — [[BRD (AiFina)]] F-RPT-6.

## Cold-start без AiResto

Для клиентов без AiResto процесс не существует — выручка приходит из выписки ([[Bank_Import]]) или вручную. Bundle-клиенты получают нулевой ручной ввод — главный аргумент кросс-продажи.
