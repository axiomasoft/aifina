---
type: research
plan: ERP-IMPL
item: P8.2
title: "Деньги (deep-spec): Money · Decimal-мост · allocate · CanonicalJson"
verified: 2026-07-27
model: fable/high (frontier-проход, D17)
canon:
  - "01_Data_Model_and_Tax_Engine.md §9.1 I7, §9.2"
  - "02_Codebase_Architecture.md §7.3, §7.5"
  - "00_MASTER_PLAN_V3.md D45"
sources:
  - "findings/BP-P4-money-utils.md (эталон сигнатур; этот файл добавляет строгость, не пересматривает)"
  - "findings/RAG-P8-stack-recheck.md (пины P8.1)"
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/archive/ERP-IMPL/research/10-P4-money-deep.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Archive/ERP-IMPL/research/10-P4-money-deep.md"
archive_git_blob: d234d52b6d09f1037d4dc12f65b553e5969d2b9d
---

# P8.2 — Денежный слой: доведённая спецификация (по ней пишут код без вопросов)

Статус документа: **норматив для exec P4.1** (первым в Required Reads). Отношение к
`findings/BP-P4-money-utils.md`: блюпринт остаётся эталоном раскладки файлов и тел
функций; этот файл ДОБАВЛЯЕТ строгость — полные контракты ошибок, граничные случаи,
формальные свойства с генераторами, ловушки. Дельты к телу блюпринта конечны и
перечислены в §7 (Δ1–Δ5); всё, что здесь не названо дельтой, берётся из блюпринта
байт-в-байт. Дизайн-канон (D45, I7, §7.3/§7.5) не пересматривается.

---

## 1. Публичный API

Полная публичная поверхность денежного слоя. Расширять её при реализации запрещено
(канон D45); сужать — тоже (баррел обязан экспортировать всё перечисленное).

### 1.1 `contracts/.../values/money.dart` — `Money`

```dart
@immutable
final class Money implements Comparable<Money> {
  final int amountMinor;      // int64, знаковый (разности, сторно) [BP-1]
  final String currencyCode;  // ISO 4217 alpha-3 UPPERCASE — каноническая форма

  const Money(this.amountMinor, this.currencyCode)
      : assert(currencyCode.length == 3, 'ISO 4217 alpha-3');   // Δ3
  const Money.zero(this.currencyCode)
      : amountMinor = 0, assert(currencyCode.length == 3);

  bool get isZero;                       bool get isNegative;
  Money operator +(Money other);         // guard валюты; переполнение → MoneyOverflowError (Δ1)
  Money operator -(Money other);         // guard валюты; переполнение → MoneyOverflowError (Δ1)
  Money operator -();                    // -minInt64 → MoneyOverflowError (Δ1)
  Money operator *(int factor);          // ТОЛЬКО int; через BigInt + checkedToInt (Δ1)
  bool operator >(Money o); bool operator >=(Money o);
  bool operator <(Money o); bool operator <=(Money o);          // все guard валюты
  @override int compareTo(Money other);  // guard валюты
  // == / hashCode: по (amountMinor, currencyCode); разные валюты НЕ равны, БЕЗ throw
  // toString(): 'Money(<amountMinor> <currencyCode>)' — диагностика, НЕ UI-формат
}
```

Семантика, которую блюпринт оставлял неявной — теперь норматив:

- **Равенство тотально, порядок частичен.** `==` между валютами — `false` без throw
  (иначе `Map`/`Set` с Money невозможны); `compareTo`/`<`/`>` между валютами —
  `CurrencyMismatchError`. Следствие: `List<Money>.sort()` на смешанном списке валют
  ОБЯЗАН бросать — это фича, не баг (см. ловушку Т7).
- **Каноническая форма кода валюты** — ровно 3 символа `A–Z`. Const-конструктор
  проверяет только длину (`assert`, Δ3): полная проверка регистра не
  const-вычислима. Нормализация (`'rub'` → `'RUB'`) — обязанность границы ввода
  (DTO/parse/маппер Drift-row), НЕ конструктора: `Money(100, 'rub') != Money(100, 'RUB')`,
  и это ловится тестом границы, а не арифметикой.
- **Переполнение int64 — ошибка, не wrap (Δ1).** Dart на native/wasm молча
  заворачивает int64 по модулю 2^64. Контракт: для всех операций `+`, `-`, унарного
  `-`, `*` — если математический результат ∉ `[−2^63, 2^63)`, бросается
  `MoneyOverflowError` с точным BigInt-значением. Референс-реализация guard'ов:

```dart
Money operator +(Money other) {
  _guardCurrency(other, '+');
  final s = amountMinor + other.amountMinor;
  // знаки слагаемых равны, знак суммы отличается ⇒ int64-wrap
  if ((amountMinor >= 0) == (other.amountMinor >= 0) && (s >= 0) != (amountMinor >= 0)) {
    throw MoneyOverflowError(BigInt.from(amountMinor) + BigInt.from(other.amountMinor));
  }
  return Money(s, currencyCode);
}

Money operator -(Money other) {
  _guardCurrency(other, '-');
  final d = amountMinor - other.amountMinor;
  // знаки операндов различны, знак разности != знаку уменьшаемого ⇒ wrap
  if ((amountMinor >= 0) != (other.amountMinor >= 0) && (d >= 0) != (amountMinor >= 0)) {
    throw MoneyOverflowError(BigInt.from(amountMinor) - BigInt.from(other.amountMinor));
  }
  return Money(d, currencyCode);
}

Money operator -() {
  if (amountMinor == _minInt64) throw MoneyOverflowError(-BigInt.from(_minInt64));
  return Money(-amountMinor, currencyCode);
}

Money operator *(int factor) => Money(
    checkedToInt(BigInt.from(amountMinor) * BigInt.from(factor)), currencyCode);

const int _minInt64 = -0x8000000000000000;
```

### 1.2 `contracts/.../values/rounding_mode.dart`

```dart
enum RoundingMode { halfUp, halfEven, down, up, floor, ceiling }
```

Без изменений к блюпринту. Дефолтного режима НЕ существует нигде в слое: каждый
Decimal→int путь получает `RoundingMode` явным параметром. Политика «какой режим где»
— Rounding Contract `axioma_tax` (P6/P8.5), utils дают только механику.

### 1.3 Ошибки слоя — карта механизмов (§7.3 канона)

| Тип | Базовый класс | Когда | Ловить? |
|:--|:--|:--|:--|
| `CurrencyMismatchError(op, left, right)` | `Error` | смешение валют в арифметике/порядке | нет — баг вызывающего |
| `MoneyOverflowError(BigInt value)` | `Error` | результат вне int64 (операторы, `checkedToInt`) | нет — баг/порча данных |
| `CanonicalJsonError(message, offending)` | `Error` | недопустимый вход канонизации (§1.7) | нет — чинится на источнике |
| `ArgumentError` | `Error` | контрактные нарушения: пустые/отрицательные веса, `denominator <= 0`, ставка точнее 10⁻⁹ | нет |

`Result`/`Failure` в utils-слое НЕ появляются: здесь нет бизнес-исходов, только
ошибки программиста и инварианты (§7.3, строка «ошибка программиста»).

### 1.4 `packages/axioma_utils/src/money/money_decimal.dart` — мост и единственная точка округления

```dart
/// ЕДИНСТВЕННАЯ точка округления слоя. denominator <= 0 → ArgumentError (Δ2 — throw, не assert).
BigInt divRounded(BigInt numerator, BigInt denominator, RoundingMode mode);

/// BigInt → int64 с проверкой диапазона; вне диапазона → MoneyOverflowError.
int checkedToInt(BigInt v);

extension MoneyDecimal on Money {
  /// amountMinor × factor, промежуточно BigInt-рациональное, округление ЯВНОЕ.
  /// factor любого знака; результат вне int64 → MoneyOverflowError.
  Money multiplyDecimal(Decimal factor, RoundingMode mode);
}
```

Тело `divRounded` — по блюпринту §3 с одной правкой (Δ2): первая строка —
`if (denominator <= BigInt.zero) throw ArgumentError.value(...)` вместо `assert`.
Причина: `assert` исчезает в release-сборке, и отрицательный знаменатель молча
инвертирует направление округления для всех режимов, кроме `down` (см. Т1).

Нормативная семантика режимов на точной дроби n/d (d > 0), включая отрицательные n:

| mode | правило | −3/2 | 3/2 | −5/2 | 5/2 | −7/5 | 7/5 |
|:--|:--|--:|--:|--:|--:|--:|--:|
| `down` | к нулю | −1 | 1 | −2 | 2 | −1 | 1 |
| `up` | от нуля | −2 | 2 | −3 | 3 | −2 | 2 |
| `floor` | к −∞ | −2 | 1 | −3 | 2 | −2 | 1 |
| `ceiling` | к +∞ | −1 | 2 | −2 | 3 | −1 | 2 |
| `halfUp` | ближайшее; .5 → от нуля | −2 | 2 | −3 | 3 | −1 | 1 |
| `halfEven` | ближайшее; .5 → чётное | −2 | 2 | −2 | 2 | −1 | 1 |

Таблица — норматив и одновременно unit-тест (24 клетки переносятся в тест дословно).

### 1.5 `packages/axioma_utils/src/money/rate_nano.dart`

```dart
const int nanoScale = 1000000000; // 10^9 — масштаб ВСЕХ *_nano ставок (I7)

/// amountMinor × (rateNano / 10^9) → minor. Знаки обоих аргументов разрешены.
int applyRateNano(int amountMinor, int rateNano, RoundingMode mode);

/// Decimal → nano БЕЗ округления: точнее 10^-9 → ArgumentError;
/// |результат| вне int64 → MoneyOverflowError (через checkedToInt).
int rateNanoFromDecimal(Decimal rate);

/// nano → Decimal, всегда точная (знаменатель — степень 10).
Decimal rateFromNano(int rateNano);
```

Уточнения к блюпринту: (а) знак ставки на уровне моста НЕ ограничен —
отрицательные коэффициенты (корректировки, сторно-ставки) легальны; запрет
отрицательной ставки, где он нужен, — политика домена-потребителя; (б) «идемпотентность»
из BP §7 читается как ДЕТЕРМИНИЗМ (повтор вызова с теми же аргументами → тот же
результат), а не как f(f(x)) == f(x) — второе для умножения на ставку бессмысленно.

### 1.6 `packages/axioma_utils/src/money/allocation.dart` — `allocate`

```dart
extension MoneyAllocation on Money {
  /// Largest-remainder: Σ результата == this, детерминированно, без потери единиц.
  /// weights: непустой, все >= 0, Σ > 0 — иначе ArgumentError.
  List<Money> allocate(List<int> weights);
  /// Поровну на n частей; n <= 0 → ArgumentError (через allocate: пустой список).
  List<Money> allocateEvenly(int parts);
}
```

Тело — блюпринт §3.1 байт-в-байт (оно и есть решение). Нормативные следствия
алгоритма, которые исполнитель обязан знать, а не выводить:

- **Знак выносится**: largest-remainder считается на |amount|, знак возвращается в
  конце → для всех amount, weights: `(-m).allocate(w)[i] == -(m.allocate(w)[i])`
  поэлементно (антисимметрия — свойство A6).
- **Нулевой вес получает ровно 0**: leftover строго меньше числа ненулевых
  остатков (Σrem = leftover·den, каждый rem < den), поэтому индексы с rem = 0
  доначисления не получают никогда — структурная гарантия, не случайность.
- **Tie-break — меньший индекс** при равных остатках. `List.sort` в Dart
  НЕ стабилен — компаратор обязан сравнивать `(rem desc, index asc)` явно (Т5).
- **Переполнение невозможно по построению** (|part_i| ≤ |amount|), `checkedToInt`
  в возврате — защита от дефекта редактирования, не рабочая ветвь.
- `weights` может содержать ЛЮБЫЕ неотрицательные int; переполнение произведения
  `total × w_i` исключено BigInt-арифметикой внутри.

### 1.7 `packages/axioma_utils/src/json/canonical_json.dart` — `CanonicalJson`

```dart
abstract final class CanonicalJson {
  static String canonicalize(Object? value);      // недопустимый вход → CanonicalJsonError
  static Uint8List canonicalBytes(Object? value); // UTF-8 от canonicalize
}
```

Правила канонизации — блюпринт §6, доведённые до однозначности:

1. **Ключи объектов сортируются по байтам UTF-8** каноничного представления ключа.
   НОРМАТИВ: сравнение — побайтовое на `utf8.encode(key)`, НЕ `String.compareTo`.
   `String.compareTo` сравнивает UTF-16 code units и расходится с байтовым порядком,
   когда среди ключей есть символы `U+E000..U+FFFF` рядом с символами вне BMP (Т3).
   Примечание: RFC 8785 (JCS) сортирует по UTF-16 code units — наш канон СОЗНАТЕЛЬНО
   строже/иной («ориентир — RFC 8785», не соответствие); чинить реализацию «под JCS»
   запрещено — сломаются все ранее посчитанные facts_hash.
2. Ноль незначащих пробелов и переводов строк.
3. **Числа: только `int`.** Любой не-int `num` (в т.ч. `-0.0`, `NaN`, `Infinity`) →
   `CanonicalJsonError`; проверка типа — строго `is int` ДО `is num`-ветвей.
   `int` сериализуется десятично, без ведущих нулей, `+` и экспоненты; в Dart
   int-значения `-0` не существует, поэтому правило «-0 → 0» блюпринта — защита
   будущего текстового входа, в объектном API оно недостижимо (документировать
   комментарием, теста не требует).
4. Строки: минимальный escape `\" \\ \b \f \n \r \t`; прочие управляющие
   (`U+0000..U+001F`) → `\u00XX` (hex — lowercase); всё не-ASCII — сырой UTF-8 без
   `\uXXXX`. **Непарный суррогат в строке → `CanonicalJsonError`** (Δ4): `utf8.encode`
   молча заменяет его на U+FFFD, что склеивает разные входы в одни байты — коллизия
   хэша (Т9). Ключи проверяются тем же правилом.
5. Допустимые входы: `Map<String, Object?>` / `List<Object?>` / `int` / `String` /
   `bool` / `null`. Ключ не-`String` → `CanonicalJsonError`. `DateTime`, `Money`,
   `Decimal`, `Uint8List` и прочее → `CanonicalJsonError`: сериализация в примитивы
   — ДО канонизации (`Money` → `{"amountMinor": int, "currency": String}`).
6. Порядок элементов массива сохраняется (значимый).
7. Употребление: `factsHash = sha256Hex(CanonicalJson.canonicalBytes(facts))`.

## 2. Инварианты

| # | Инвариант | Чем держится |
|:--|:--|:--|
| MI-1 | В слое нет `double` ни в одной сигнатуре, поле, промежуточном значении (I7) | custom-lint SP-9 + grep Validation P4.1 + property на суммах > 2^53 (A1-генератор) |
| MI-2 | Каждый путь Decimal→int проходит `divRounded` с явным `RoundingMode` | единственность точки: grep `\.round\(|toBigInt\(` по `money/` пуст |
| MI-3 | `Σ allocate(w) == вход` — копейка не теряется и не рождается | свойство A1 (1000+ кейсов, включая отрицательные и граничные) |
| MI-4 | Арифметика Money никогда не заворачивает int64 молча | guard'ы Δ1 + свойство M7 |
| MI-5 | `canonicalBytes` инъективна на допустимых входах (нет двух разных входов с одними байтами) | reject double/суррогатов/не-String ключей (Δ4) + тесты C2/C5/C6 |
| MI-6 | Детерминизм: для всех функций слоя повтор вызова с теми же аргументами даёт байт-в-байт тот же результат | свойства A2/M5/C1; в слое нет `DateTime.now()`, `Random` без seed, платформо-зависимых веток |
| MI-7 | Равенство Money тотально, порядок — только внутри валюты | тесты M3 + документированное следствие для sort (Т7) |

## 3. Граничные случаи (норматив поведения)

- **Отрицательные суммы** — полноправны во всём слое (сторно, разности, кредитовые
  ноты): арифметика, `allocate` (антисимметрия A6), `applyRateNano`, `multiplyDecimal`.
  Неотрицательность, где нужна, — guard доменного конструктора потребителя ([BP-1]).
- **Переполнение int64** — всегда `MoneyOverflowError` с точным BigInt-значением,
  никогда wrap и никогда «тихое BigInt-продолжение» (тип поля — int64, I7).
- **Деление на ноль / отрицательный знаменатель** — `ArgumentError` из `divRounded`
  ДО каких-либо вычислений (Δ2); `allocate` с Σweights == 0 — `ArgumentError`;
  `allocateEvenly(0)` — `ArgumentError`.
- **Кратность минорной единицы валюты**: `amountMinor` — непрозрачный счётчик
  минорных единиц; слой НЕ знает экспоненту ISO 4217 (JPY=0, RUB=2, BHD=3) и НЕ
  проверяет кратность. Валидация «в JPY нет копеек» и кассовые округления к 5
  сантимам — граница ввода и Rounding Contract домена соответственно. Утилиты
  гарантируют лишь: дробная минорная единица НЕ может возникнуть ни в одной
  операции слоя (всё — целочисленно).
- **Неканоничный код валюты** (`'rub'`, `'RU '`) — не ловится арифметикой (guard
  сравнивает строки как есть); ловится const-assert'ом длины (Δ3) и тестом границы
  ввода. Это осознанная цена zero-dep value-типа.
- **Платформа**: контракт слоя требует настоящий int64 — native и dart2wasm.
  Компиляция dart2js ЗАПРЕЩЕНА для пакетов слоя (там `int` — это IEEE-число с
  безопасными целыми до 2^53, `is int` истинен для `1.0` — рушатся MI-1/MI-4);
  запрет фиксируется в README пакета и CI-матрице (native + wasm).

## 4. Тест-матрица (формально)

Раннер property-тестов — `kiri_check ^1.3.1` (пин P8.1 подтверждён); допустимый
фолбэк до его подключения — `package:test` + `Random(fixedSeed)` (форма BP §7);
свойства при смене раннера НЕ меняются. Генераторы (обозначения kiri_check):

- `genAmount` = `frequency([(8, integer(min: -10^15, max: 10^15)), (2, oneOf([0, 1, -1, 2^62, -2^62, maxInt64, minInt64+1]))])` — типичные + граничные;
- `genWeights` = `list(integer(min: 0, max: 10^6), min: 1, max: 40)`, с гарантией Σ>0 (при всех нулях — `w[0]=1`);
- `genRate` = `integer(min: -5·10^9, max: 5·10^9)` (nano; охватывает ставки >100% и отрицательные);
- `genMode` = `oneOf(RoundingMode.values)`;
- `genDecimal` = пара `(mantissa: integer(-10^12..10^12), scale: integer(0..9))` → `Decimal.parse('${mantissa}e-${scale}')`;
- `genJson` = рекурсивный генератор глубины ≤4 из `{int, String (вкл. не-ASCII и управляющие), bool, null, List, Map<String,·>}`.

| ID | Свойство (формально) | Генераторы | Файл BP §7 |
|:--|:--|:--|:--|
| A1 | для всех (a: genAmount, w: genWeights): `Σ Money(a,'RUB').allocate(w).amountMinor == a` и `длина == w.length` | genAmount × genWeights | money_allocation |
| A2 | для всех (a, w): `allocate(w)` дважды → списки поэлементно идентичны (детерминизм) | genAmount × genWeights | money_allocation |
| A3 | для всех (a, w): `w[i] == 0 ⇒ result[i] == Money.zero` | genWeights с принудительными нулями | money_allocation |
| A4 | для всех (a, w, i): `|result[i]·Σw − a·w[i]| < Σw` (эквивалент «|part − точная доля| < 1 минорной единицы», сверка в BigInt без деления) | genAmount × genWeights | money_allocation |
| A5 | golden: `Money(100,'RUB').allocateEvenly(3) == [34,33,33]` (largest-remainder, tie → меньший индекс) | — | money_allocation |
| A6 | для всех (a, w): `Money(-a).allocate(w)[i] == -(Money(a).allocate(w)[i])` (антисимметрия знака) | genAmount≥0 × genWeights | money_allocation |
| M1 | для всех (a, b, c одной валюты, без overflow): `(a+b)+c == a+(b+c)` и `a+b == b+a` | genAmount×3 (суженный до ±10^15) | money_arithmetic |
| M2 | для всех a: `a + zero == a`; `a − a == zero`; `-(-a) == a` (a != minInt64) | genAmount | money_arithmetic |
| M3 | для всех (a, b): валюты различны ⇒ `+`, `−`, `compareTo`, `<` бросают `CurrencyMismatchError`, а `==` возвращает false БЕЗ throw | genAmount×2, пары валют | money_arithmetic |
| M4 | для всех (a, d: genDecimal): `multiplyDecimal(d, halfUp) != multiplyDecimal(d, halfEven)` ⇒ точная дробь a·d имеет дробную часть РОВНО ½ | genAmount × genDecimal | money_arithmetic |
| M5 | для всех (lines: list(genAmount), r: genRate, m: genMode): `|Σ applyRateNano(line_i, r, m) − applyRateNano(Σ line_i, r, m)| <= lines.length` (в минорных единицах, §9.2 «Округление»); повтор вызова → тот же результат | list(genAmount) × genRate × genMode | money_arithmetic |
| M6 | для всех (n, d>0, m): `|n − divRounded(n,d,m)·d| < d` (погрешность < 1 шага); `d делит n ⇒ divRounded == n/d` точно для всех режимов; `divRounded(−n,d,floor) == −divRounded(n,d,ceiling)`; `divRounded(−n,d,down) == −divRounded(n,d,down)`; half-режимы: `divRounded(−n,d,m) == −divRounded(n,d,m)` | BigInt-пары из genAmount, genMode | money_arithmetic |
| M7 | для всех граничных пар: `Money(maxInt64) + Money(1)` / `Money(minInt64+1) − Money(2)` / `-Money(minInt64)` / `Money(maxInt64) * 2` → `MoneyOverflowError`; те же операции в BigInt-контроле дают значение вне int64 | граничный набор | money_arithmetic |
| M8 | 24-клеточная таблица §1.4 — дословно (unit, не property) | — | money_arithmetic |
| M9 | для всех (rate точнее 10⁻⁹): `rateNanoFromDecimal` → `ArgumentError`; для всех (r: genRate): `rateNanoFromDecimal(rateFromNano(r)) == r` (round-trip) | genRate, genDecimal scale 10..12 | money_arithmetic |
| C1 | для всех (j: genJson): перестановка порядка вставки ключей всех Map ⇒ `canonicalBytes` байт-в-байт равны | genJson + shuffle | canonical_json (unit) |
| C2 | вход, содержащий не-int `num` (включая `-0.0`, `double.nan`) на любой глубине → `CanonicalJsonError` | genJson с инъекцией | canonical_json |
| C3 | вложенные структуры глубины 4 канонизируются; порядок массивов сохранён | golden-набор | canonical_json |
| C4 | ключи `['�', '\u{10000}', 'z']` сортируются в порядке байтов UTF-8 (`z` < `�` < `\u{10000}`), НЕ в порядке String.compareTo | golden | canonical_json |
| C5 | строка/ключ с непарным суррогатом (`'\uD800'`) → `CanonicalJsonError` | golden | canonical_json |
| C6 | `Map` с не-String ключом, `DateTime`, `Uint8List` на входе → `CanonicalJsonError` | golden | canonical_json |
| C7 | golden-хэш: фиксированный документ → фиксированный `sha256Hex` (защита канона от «улучшений» реализации) | golden | canonical_json |
| U1–U4 | round-trip / нормализация регистра / порядок строк == байт == хронология / невалидные формы → `FormatException` — контракт `Ulid` заморожен BP §4/§7; формализация наследуется из BP дословно (Ulid — вне денежного скоупа P8.2, свойства перечислены для полноты BP §7) | по BP §7 | ulid_roundtrip |

Обязательный объём: property-группы A и M — ≥1000 кейсов каждая с фиксированным
seed (анти-самообман P4.1: проверяется чтением теста).

## 5. Ловушки реализации

Каждая — конкретная ошибка, которую исполнитель сделает «естественно», и механизм отлова.

| # | Ловушка | Чем ловится |
|:--|:--|:--|
| Т1 | `assert(denominator > 0)` вместо явного throw: в release-сборке assert исчезает, отрицательный знаменатель молча инвертирует направление округления (floor↔ceiling, halfUp «к нулю»), ноль — невнятный `UnsupportedError` из глубины BigInt | Δ2 (явный `ArgumentError`) + unit: `divRounded(n, 0)` и `divRounded(n, -1)` → `ArgumentError` |
| Т2 | Перенос интуиции Python/SQL: «`~/` — это floor». В Dart `~/` — трункация К НУЛЮ; на отрицательных числителях floor/halfEven уезжают на единицу | таблица M8 (24 клетки, все знаки) + соотношения M6 (`floor(−n) == −ceiling(n)`) |
| Т3 | Сортировка ключей CanonicalJson через `String.compareTo` (UTF-16 code units): для ASCII совпадает с байтами UTF-8, поэтому тесты «на глаз» зелёные; расходится на ключах `U+E000..U+FFFF` против символов вне BMP → facts_hash несовместим между реализациями | C4 (golden-порядок `z < � < \u{10000}`) + C7 (golden-хэш) |
| Т4 | «Временный» `double` в сравнении остатков `allocate` (`rem/den` как дробь) или в multiplyDecimal: на суммах > 2^53 теряет точность молча | MI-1: grep `\bdouble\b` пуст (в коде слоя double запрещён как класс) + генератор A1/M-групп с amounts до 10^15 и границей minInt64+1 |
| Т5 | Tie-break остатка через голый `sort((a,b) => rem[b].compareTo(rem[a]))`: `List.sort` в Dart НЕ стабилен — при равных остатках порядок платформозависим, распределение недетерминировано | A2 (детерминизм повтора) + A5 (golden `[34,33,33]`) + явный вторичный ключ `index asc` в компараторе |
| Т6 | Арифметика Money «как в блюпринте v0»: `amountMinor + other.amountMinor` без guard — молчаливый int64-wrap; особенно `*` (умножение суммы на количество) | Δ1 + M7 (граничные суммы) — wrap структурно невозможен |
| Т7 | `List<Money>.sort()`/`compareTo` на смешанных валютах: исполнитель «чинит» бросающий compareTo, возвращая сравнение по коду валюты — ломает частичность порядка и маскирует баг данных | M3: `compareTo` разных валют ОБЯЗАН бросать `CurrencyMismatchError` — тест зафиксирован, «починка» его красит |
| Т8 | `is num`-ветвь раньше `is int` в CanonicalJson (или `value is num && value is! double`): на dart2js пропустит double-значения, на native пропустит `-0.0` в int-ветку через неявные касты сериализатора | C2 (`-0.0`, `nan` на любой глубине → `CanonicalJsonError`) + порядок веток «`is int` первым» — норматив §1.7 п.3 |
| Т9 | Непарные суррогаты: `utf8.encode('\uD800...')` молча даёт U+FFFD — две РАЗНЫЕ строки дают одни байты, инъективность канонизации (MI-5) рушится, подпись/facts_hash коллизирует | Δ4 + C5; проверка суррогатных пар — при обходе строки до encode |
| Т10 | Округление «по месту» через `Decimal.round()`/`toBigInt()` внутри multiplyDecimal или rateNanoFromDecimal — скрытый дефолтный режим (half-even у decimal-пакета) в обход единственной точки | MI-2: grep `\.round\(|toBigInt\(` по `money/` пуст; M4 (рассинхрон halfUp/halfEven виден только на ½-границе); M9 (потеря точности ставки → `ArgumentError`, не тихое округление) |

## 6. Разрешённые/закрытые спорные места

1. **UTF-8 vs UTF-16 порядок ключей** — блюпринт назвал байтовую сортировку «как
   RFC 8785», хотя JCS сортирует по UTF-16. НОРМАТИВ: байты UTF-8 (текст блюпринта
   первичен, ссылка на RFC — информативна и неточна). Совместимость с внешними
   JCS-реализациями НЕ является целью: канонизация внутренняя (facts_hash, подписи
   контент-пакетов). Зафиксировано здесь, open-question не требуется.
2. **Overflow-семантика операторов Money** — блюпринт не проверял; wrap в деньгах
   недопустим (I7 по духу: «double запрещён» — про тихую потерю точности, wrap — та
   же тихая порча). Закрыто Δ1 без изменения публичной поверхности (новых символов
   нет, добавлена ошибка `MoneyOverflowError` в уже существующей таксономии).
3. **«-0 нормализуется в 0»** — в объектном API недостижимо (int-значения −0 в Dart
   нет; `-0.0` — не-int num и отклоняется раньше). Правило сохранено как комментарий
   на будущий текстовый вход, тестируется только reject `-0.0` (C2).
4. **`decimal`-пакет: [UNVERIFIED] версия.** P8.1 не проверял пин `decimal`
   (отсутствовал в списке фактов INDEX). API, на который опирается мост
   (`Decimal.toRational()`, `Rational.numerator/denominator`, `Rational.toDecimal()`),
   стабилен в линии decimal 2.x–3.x, но ТОЧНЫЙ пин обязан установить P1.2 через
   `dart pub info decimal` (его Code Guidance это уже предписывает). Если API
   разойдётся — правка ТОЛЬКО внутри тел моста, контракты этого файла неизменны.

## 7. Дельты к блюпринту (конечный список)

| Δ | Что | Где в BP | Класс |
|:--|:--|:--|:--|
| Δ1 | Overflow-guard'ы `+`, `−`, унарного `−`, `*` (BigInt-точная диагностика, `MoneyOverflowError`) | §2 (операторы Money) | строгость, API не расширен |
| Δ2 | `divRounded`: явный `ArgumentError` при `denominator <= 0` вместо `assert` | §3 | строгость (release-поведение) |
| Δ3 | const-assert `currencyCode.length == 3` в обоих конструкторах Money | §2 | строгость |
| Δ4 | CanonicalJson: reject непарных суррогатов (строки и ключи); нормативный порядок веток `is int` первым; байтовая сортировка ключей объявлена нормативом с явным расхождением от JCS | §6 | строгость + снятие двусмысленности |
| Δ5 | `rate_nano`: знак ставки не ограничен (норматив); «идемпотентность» BP §7 прочитана как детерминизм повтора | §3/§7 | снятие двусмысленности |

Всё остальное — раскладка файлов §1, тела `divRounded`/`allocate`/`multiplyDecimal`
§3–§3.1, контракты `Ulid`/`Clock`/`BusinessDate`/`DateRange` §4–§5 — берётся из
блюпринта без изменений; этот файл их не дублирует.

## 8. Влияние на item P4.1

- Этот файл — ПЕРВЫЙ в Required Reads P4.1 (внесено этим же item'ом P8.2).
- Code Guidance P4.1: денежная часть реализуется «BP как эталон тел + Δ1–Δ5 и
  нормативы §1.4/§1.7 этого файла»; тест-матрица §4 (A/M/C-группы) — обязательный
  минимум property-контура вместо самостоятельной интерпретации BP §7.
- Новых открытых вопросов нет; [UNVERIFIED] пин `decimal` — держатель P1.2 (§6 п.4).
