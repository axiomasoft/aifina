---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Brain 2e63ffd8:05 - Projects/01 - Startups/Finbrain/03_Dev/Core_Package_dart_core_platform.md"
archive_git_blob: 6a362b8020b8c74ebcb65e9f17a8438bcb20bbc1
---

# dart_core_platform — Общее ядро экосистемы

## Зачем выносить общий код?

FinBrain и RestoPlatform — разные продукты, но они **оперируют одними и теми же бизнес-сущностями**: контрагенты, транзакции, счета учёта, организации, пользователи, валюты. Если каждая система будет иметь свою копию этих моделей, возникнет:

- Рассинхронизация данных при передаче из RestoPlatform в FinBrain
- Дублирование кода финансовых вычислений (округление, валюты, НДС)
- Несовместимые форматы JSON при API-взаимодействии
- Двойная поддержка UI-компонентов (кнопки, таблицы, диаграммы)

**Решение:** Приватный Dart-пакет `dart_core_platform`, подключаемый в `pubspec.yaml` обоих проектов через приватный Git-URL.

---

## Структура репозитория ядра

```
dart_core_platform/
├── lib/
│   ├── src/
│   │   ├── models/              # Shared DTO / Domain Models
│   │   │   ├── organization.dart
│   │   │   ├── user.dart
│   │   │   ├── counterparty.dart
│   │   │   ├── transaction.dart
│   │   │   ├── account.dart         # Счета плана счетов (FinBrain)
│   │   │   ├── order.dart           # Заказ (RestoPlatform)
│   │   │   ├── order_item.dart      # Позиция заказа
│   │   │   ├── product.dart         # Номенклатура / блюдо
│   │   │   ├── modifier.dart        # Модификатор блюда
│   │   │   └── currency.dart
│   │   │
│   │   ├── finance/             # Финансовое ядро
│   │   │   ├── double_entry/
│   │   │   │   ├── ledger.dart          # Главная книга (Double-Entry)
│   │   │   │   ├── journal_entry.dart   # Проводка (Дебет + Кредит)
│   │   │   │   └── account_balance.dart # Остаток по счёту
│   │   │   ├── multi_currency/
│   │   │   │   ├── currency_converter.dart
│   │   │   │   └── exchange_rate.dart
│   │   │   ├── tax/
│   │   │   │   ├── vat_calculator.dart  # НДС (10%, 20%)
│   │   │   │   └── tax_rule.dart
│   │   │   └── audit/
│   │   │       ├── audit_trail.dart     # Аудит лог (immutable)
│   │   │       └── reversal.dart        # Сторнирование
│   │   │
│   │   ├── events/              # Event Bus (общая шина событий)
│   │   │   ├── event_bus.dart
│   │   │   ├── events/
│   │   │   │   ├── order_created_event.dart
│   │   │   │   ├── order_item_added_event.dart
│   │   │   │   ├── payment_processed_event.dart
│   │   │   │   └── transaction_posted_event.dart
│   │   │   └── plugin_registry.dart     # Реестр плагинов
│   │   │
│   │   ├── plugins/             # Плагинный движок
│   │   │   ├── plugin_interface.dart    # Абстракция плагина
│   │   │   ├── js_sandbox.dart          # JS-интерпретатор (flutter_js)
│   │   │   ├── lua_sandbox.dart         # Lua-интерпретатор (опционально)
│   │   │   └── extension_slot.dart      # UI Extension Slot Widget
│   │   │
│   │   ├── sync/                # Синхронизация offline/online
│   │   │   ├── sync_queue.dart          # Очередь накопленных транзакций
│   │   │   ├── sync_strategy.dart       # Абстракция стратегии синхронизации
│   │   │   └── conflict_resolver.dart   # Разрешение конфликтов при мёрже
│   │   │
│   │   ├── receipt/             # ESC/POS печать чеков
│   │   │   ├── escpos_generator.dart    # Генератор ESC/POS команд
│   │   │   ├── receipt_template.dart    # Шаблон чека
│   │   │   └── printer_adapter.dart     # Абстракция принтера
│   │   │
│   │   ├── ui/                  # Shared UI Kit (Flutter)
│   │   │   ├── tokens/
│   │   │   │   ├── colors.dart
│   │   │   │   ├── typography.dart
│   │   │   │   └── spacing.dart
│   │   │   ├── widgets/
│   │   │   │   ├── core_button.dart
│   │   │   │   ├── data_table_widget.dart
│   │   │   │   ├── currency_input.dart
│   │   │   │   ├── extension_slot_widget.dart
│   │   │   │   └── status_badge.dart
│   │   │   └── charts/
│   │   │       ├── bar_chart_widget.dart
│   │   │       ├── line_chart_widget.dart
│   │   │       └── pie_chart_widget.dart
│   │   │
│   │   └── utils/               # Утилиты
│   │       ├── money.dart               # Тип Money (сумма + валюта)
│   │       ├── date_period.dart         # Период (с/по)
│   │       ├── pagination.dart          # Пагинация запросов
│   │       └── validators.dart          # Валидация ИНН, БИК, ОГРН
│   │
│   └── dart_core_platform.dart  # Barrel export
│
├── test/
│   ├── finance/
│   │   ├── double_entry_test.dart
│   │   ├── multi_currency_test.dart
│   │   └── vat_calculator_test.dart
│   ├── sync/
│   │   └── sync_queue_test.dart
│   └── receipt/
│       └── escpos_generator_test.dart
│
└── pubspec.yaml
```

---

## Что именно является общим

### 1. Финансовое ядро (Double-Entry + Immutability)

```dart
// lib/src/finance/double_entry/journal_entry.dart
class JournalEntry {
  final String id;
  final DateTime postedAt;       // Дата проводки
  final String debitAccountId;   // Счёт дебета
  final String creditAccountId;  // Счёт кредита
  final Money amount;            // Сумма в типе Money
  final String? description;
  final String? referenceId;     // Ссылка на исходный документ (заказ, накладная)

  // Проводки иммутабельны — нет сеттеров
  // Корректировка = новая проводка-сторно + новая корректирующая проводка
  const JournalEntry({...});
}
```

Используется: **FinBrain** (основной учёт) + **RestoPlatform** (проведение оплат в финансовый журнал).

---

### 2. Тип Money (защита от float-ошибок)

```dart
// lib/src/utils/money.dart
class Money {
  final int amountMinorUnits;  // Сумма в минимальных единицах (копейки)
  final Currency currency;

  Money operator +(Money other) { ... }  // Только одинаковая валюта
  Money operator *(Decimal factor) { ... }  // Умножение на коэффициент
  
  String formatted() => ...  // "1 234,56 ₽"
}
```

Все суммы в системе хранятся в целых числах (минорных единицах) — никаких `double`.

---

### 3. Event Bus (шина событий)

```dart
// lib/src/events/event_bus.dart
abstract class CoreEvent { final DateTime occurredAt; }

class EventBus {
  final _controller = StreamController<CoreEvent>.broadcast();
  
  Stream<T> on<T extends CoreEvent>() => 
    _controller.stream.whereType<T>();
  
  void emit(CoreEvent event) => _controller.add(event);
}
```

Оба проекта подписываются на события и расширяют систему без изменения ядра.

---

### 4. Plugin Registry (плагинный движок)

```dart
// lib/src/plugins/plugin_interface.dart
abstract class CorePlugin {
  String get id;
  String get name;
  List<String> get subscribedEvents;
  
  Future<Map<String, dynamic>> handle(
    String eventType, 
    Map<String, dynamic> context,
  );
}
```

Регистрация плагина одинакова в обоих проектах. JS-скрипт из БД передаётся в `JsSandbox`.

---

### 5. Sync Queue (очередь синхронизации)

```dart
// lib/src/sync/sync_queue.dart
class SyncQueue {
  // Накапливает транзакции в offline-режиме
  // При восстановлении соединения — отправляет пакетами
  // Поддерживает идемпотентные ключи (нет дублей)
  Future<void> enqueue(SyncItem item);
  Future<List<SyncItem>> dequeueAll();
  Future<void> markSynced(String itemId);
}
```

Используется: **RestoPlatform** (локальный сервер → облако FinBrain).

---

### 6. ESC/POS генератор чеков

```dart
// lib/src/receipt/escpos_generator.dart
class EscPosGenerator {
  Uint8List generateReceipt(ReceiptTemplate template);
  Uint8List generateKitchenTicket(Order order);
  Uint8List openCashDrawer();
}
```

Используется: **RestoPlatform** (кассовые чеки, кухонные талоны) + возможно **FinBrain** (расходные накладные).

---

## Подключение к проектам

```yaml
# finbrain/pubspec.yaml и restobrain/pubspec.yaml
dependencies:
  dart_core_platform:
    git:
      url: https://github.com/YOUR_ORG/dart_core_platform.git
      ref: v1.2.0  # Пинируем версию — никаких сюрпризов
```

```bash
# Обновление ядра в конкретном проекте
dart pub upgrade dart_core_platform
dart pub get
```

---

## Версионирование ядра

| Изменение | Версия |
|:---|:---|
| Новые утилиты, виджеты (backward compatible) | `1.x.x` → `1.x+1.x` |
| Новые поля в моделях (с дефолтами) | `1.x.x` → `1.x.x+1` |
| Breaking change в DTO или API контрактах | `1.x.x` → `2.0.0` |

> ⚠️ **КРИТИЧЕСКИ ВАЖНО:** Перед обновлением мажорной версии ядра — одновременный PR в оба репозитория (FinBrain + RestoPlatform). Нельзя обновить ядро в одном проекте без другого — сломается синхронизация данных.
