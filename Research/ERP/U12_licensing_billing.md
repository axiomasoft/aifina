---
title: "U12 — Licensing, Billing & Vendor Payouts (research base for Фаза 13)"
project: Axioma
type: research
created: 2026-07-08
method: Perplexity Web (LIVE) 6 запросов + adversarial-верификация
tags: [axioma, research, licensing, billing, acquiring, reghub, unit-economics, phase-13]
consumes_for: [13_Licensing_Billing.md]
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U12_licensing_billing.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U12_licensing_billing.md"
archive_git_blob: 09203af823953528c9cca0a925c2c748c471791f
---

# U12 — Licensing & Billing (RAG-грунт Фазы 13)

> **Метод.** 6 запросов Perplexity Web LIVE 2026-07-08 + adversarial-пасс (обходы анти-тампера,
> KYC-нагрузка сплита, лапс-этика). Все несущие факты помечены источником. Цифры цен —
> `[UNVERIFIED — требуют sales-квоты]`, отмечены явно.

## 1. Offline-лицензирование desktop (standalone / on-prem)

**Канон-паттерн 2026 (air-gapped):** «доверься сети один раз, доверяй подписи всегда после».
- **Signed license file (lease):** JSON/CBOR-payload `{license_id, customer_id, plan/tier, expiry,
  machine_fingerprint, max_offline_TTL, grace, feature_flags}`, подписан приватным ключом вендора;
  клиент несёт **публичный ключ, вкомпилированный в бинарь**. Приватный ключ НИКОГДА не в клиенте.
- **Алгоритм подписи:** **Ed25519** = сильный современный дефолт (малые ключи, быстрая верификация,
  constant-time). RSA-2048/3072 — только для легаси. Опц. шифрование payload — AES-256-GCM
  (паттерн Keygen: `alg: aes-256-gcm+ed25519`).
- **Machine binding:** composite fingerprint из стабильных hw-id (BIOS/motherboard UUID, machine-id,
  CPU) → SHA-256; допускать **дрейф** (не флипать при мелком изменении железа) + explicit
  deactivate/move-flow, иначе support-hell легитимных юзеров.
- **Activation ceremony:** первая активация (с подключённой admin-машины/телефона: QR или файл) →
  сервер валидирует ключ, биндит fingerprint, выдаёт подписанный machine-file → перенос USB →
  дальше **полностью офлайн**, только локальная проверка подписи+биндинга, никаких phone-home.
- **TTL/grace:** license TTL 1–10 лет для промышленного air-gap, grace 7–30 дней; machine-file TTL
  короче (revocation responsiveness). `max_offline` в payload.

**Adversarial — известная поверхность обхода (крипта корректна ≠ безопасно; атаки на клиент):**
- binary patching (выпилить проверку подписи / форсить `licensed=true`) — самый частый офлайн-крак;
- stubbed crypto (подменить либу на «всегда valid») — часто проще, чем ломать Ed25519;
- license replay/clone (скопировать файл + подделать fingerprint);
- clock rollback (откат системного времени под истечение).

**Митигации (economics-shift, НЕ абсолют):** multi-layer проверки (старт + перед критч.операциями +
периодически), обфускация/control-flow flattening лицензионного модуля, integrity self-check (хэш
критч. code-region), fail-closed, sanity `expiry < build_date → invalid` (ловит replay древних
файлов), monotonic-timer против clock-rollback. **Честный предел:** от целеустремлённой reverse-team
не спасает; цель — сделать casual sharing дороже, чем оплатить.

**Dart-реализуемость (load-bearing, verify как OTel в Ф12):** **ПОДТВЕРЖДЕНО pure-Dart на Linux
desktop.** `package:cryptography` — first-class Ed25519 (`DartEd25519` дефолт pure-Dart, опц.
native-accel через `cryptography_flutter`), AES-256-GCM через `aes256`/сам `cryptography`;
`pointycastle` — RSA-примитивы (легаси). **Keygen публикует Dart reference-implementation**
(`example-dart-cryptographic-license-files`, CLI `dart run`, `alg: aes-256-gcm+ed25519`, zero-plugin).
→ ADR-018 реализуема Ed25519-primary без FFI. Источники: pub.dev/cryptography, pub.dev/aes256,
github keygen-sh/example-dart-cryptographic-license-files, keygen air-gapped example.

## 2. РФ-эквайринг: сплит-выплаты вендорам (RegHub) — закрывает UV-2

**Агентская схема = отраслевой стандарт для SMB-маркетплейса:** платформа = **merchant of record**,
эквайер проводит платёж в пользу платформы (не продавца), деньги садятся на р/с платформы, она
удерживает комиссию + агентский НДС, остаток перечисляет вендору. Юр-обвязка — **агентский
договор-оферта** с продавцами.

**Провайдеры:**
- **ЮKassa «Сплитование»** — позиционируется для маркетплейсов; гибче «из коробки», богаче методы
  оплаты, интеграция «Чеки от ЮKassa» (54-ФЗ, от 0,1%/чек). Базовая комиссия карт ~2,4–3,5%, СБП ~0,7%.
- **Т-Банк (Т-Касса) сплит-эквайринг** — прямо декларирует сплит между получателями; дешевле
  (~2,5%) при **стабильном обороте**, но требует РКО в Т-Банке + минимальный ежемесячный платёж.

**Adversarial — ключевой нюанс:** «сплит» у SMB чаще = **технико-финансовый** сценарий (приём на
счёт платформы + последующие переводы вендорам с р/с), **НЕ юридический multi-merchant split**
(последний = per-vendor KYC под эквайринг, резко усложняет онбординг вендора). → RegHub стартует с
single-MoR + payout-леджер (валидирует 03 §6.6 «RegHub = MoR»); multi-merchant — deferred под
крупный оборот.

**НДС-2026:** с 2026-01-01 ЮKassa явно выделяет **НДС 22% от суммы своей комиссии** (не с суммы
платежа); Т-Банк аналогично 20–22% на свою услугу. Влияет на COGS: эффективная стоимость эквайринга
= комиссия × 1,22. Агентский НДС на вознаграждение платформы — отдельно, по СНО платформы.

## 3. РФ SaaS-биллинг подписок (cloud-контур)

- **Рекуррент = карта+токен:** первый платёж 3DS2 → токенизация → списания по токену по расписанию.
  Обязателен для вменяемого MRR (ручное продление: отток 15–25%/цикл). Юр: оферта + явная галочка
  согласия на автосписания + уведомление до дебета + «отписаться в один клик».
- **Провайдеры:** YooKassa / CloudPayments / Robokassa / банк-эквайринг (Т-Банк, Альфа). **CloudPayments
  явно поддерживает иностранные карты + рекуррент** (токенизация при первом платеже) — важно для
  клиентов с зарубежными картами. ЮKassa/Robokassa по умолчанию РФ-карты.
- **СБП/СБПэй:** регулярные списания в 2026 всё ещё ограничены (зависят от банка), рекомендуют строить
  подписку на картах; СБП держать как дешёвый разовый способ (~0,4–1,0% против 2,5–4,0% карт). У СБП
  нет чарджбэков — споры через возвраты.
- **54-ФЗ:** чек обязателен по каждой операции с физлицом (карта И СБП), уходит покупателю (email/SMS)
  + в ОФД. Агрегаторы имеют встроенную интеграцию с онлайн-кассами (АТОЛ/Эвотор/Orange Data). Возврат
  = чек возврата прихода + операция возврата по каналу — встроить в биллинг-движок.

## 4. Модель 1С:ИТС — прецедент разделения «право пользоваться» ≠ «право обновлений»

- ИТС ПРОФ (полный: обновления платформы+конфигураций, отчётность, ЭДО, консультации) vs ТЕХНО
  (минимум: только обновления+техподдержка). Отраслевые тарифы поверх ПРОФ.
- **Обновления жёстко завязаны на активный договор ИТС:** без подписки ссылки на релизы неактивны,
  конфигурации в «недоступных». Модель **разделяет** «право пользоваться купленной версией» и «право
  получать обновления и регуляторный контент».
- **При неоплате:** программа **НЕ блокируется**, работает офлайн на последнем релизе; теряется доступ
  к новым версиям + регуляторному контенту (новые формы, изменения НК/ТК). Лицензия платформы (ключи)
  **не зависит** от ИТС.
- **Вывод для Axioma:** прямо валидирует D66/INV-REGC-9 (read-only-при-лапсе) и трёхплоскостную модель
  (лицензия ≠ контент-entitlement ≠ план-фичи). Рынок к паттерну приучен → низкий adoption-friction.

## 5. Syncfusion Commercial — частичное закрытие UV-1

- **Цена НЕ публична** (custom quote, форма «Request a Quote», ответ ≤24ч). Анекдот-ориентир (Reddit,
  1 dev / 1 app): **~$9 995/год за Flutter charting** — не list-price, но порядок «low-five-figure
  USD/год/разработчик» для серьёзного использования Essential Studio. `[UNVERIFIED — требует sales-квоты]`.
- **Community License (бесплатно)** пороги подтверждены: выручка <$1M/год, ≤5 разработчиков, ≤10
  сотрудников, привлечённый капитал ≤$3M; НЕ для госпроектов. Solo-стадия Axioma проходит; SaaS-масштаб
  пробьёт → закладываем платную подписку в COGS как ожидаемую (стоп-правило 05 §2.3 = переключение на
  OSS-адаптер `trina_grid`+`fl_chart`, потеря PDF/XLSX-export до собственной реализации).
- **Действие:** запрос sales до UI-эпика Этапа 1; в unit-economics — строка ~$10k/dev/год как рабочий
  ориентир (SP-32); финальная цифра — по квоте.

## Источники (LIVE 2026-07-08)
- Offline licensing: dev.to/how-offline-license-activation, licenseseat air-gapped guide,
  github keygen-sh/air-gapped-activation-example, keyforge licensing-best-practices.
- Dart crypto: pub.dev/cryptography (Ed25519), pub.dev/aes256, github web-of-trust/dart-pg,
  github keygen-sh/example-dart-cryptographic-license-files.
- Эквайринг/сплит: care.mandarin BaaS, yookassa fees, vc.ru top-15 сервисов, payselect compare.
- SaaS-биллинг: tenchat top-6 рекуррент, cloudpayments/recurrent, svoivit сравнение, adpass.
- 1С:ИТС: wiseadvice-it ИТС-ТЕХНО.
- Syncfusion: syncfusion.com/sales/pricing, reddit r/FlutterDev syncfusion_pricing.
