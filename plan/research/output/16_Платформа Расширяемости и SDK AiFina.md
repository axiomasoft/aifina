# Архитектура системы расширяемости, Code-First SDK 2.0, Fluent Query DSL и конструктора AiFina Studio для AiFina 2.0

Целевая платформа расширяемости **AiFina 2.0** устраняет архитектурный разрыв между пользовательской визуальной кастомизацией, генерацией прикладных решений ИИ-агентами и промышленной разработкой тиражируемых модулей за счёт введения единого канонического промежуточного представления **AxiomaIR v2.0** (\[UPSTREAM PR IN ERP-SDK\]). Взамен проприетарного Конфигуратора/EDT 1С, хрупких перехватов расширений (&Перед / &После / &Вместо) и текстовых простыней языка запросов с ручными временными таблицами (ПОМЕСТИТЬ ВТ ... ИНДЕКСИРОВАТЬ ПО)<sup>1</sup>, система объединяет три изоморфных уровня поверх уже созданного в packages/erp-sdk фундамента безопасности (AXF v1, CommandBus, PDP, TemporalRepository, AgenTools — \[EXISTING SDK\]):

1.  **Строго типизированный Code-First SDK (axioma_dev_sdk 2.0, \[UPSTREAM PR IN ERP-SDK\])** на базе Dart ^3.13.0 (первичные конструкторы class const, нулевые по стоимости extension types и контекстные сокращения точек Dart 3.10+<sup>3</sup>), где декларативный код AxiomaModuleBuilder, CatalogDef\<T\>, DocumentDef\<TDoc, TLine\>, PageDef, FormBuilder, TableBuilder и ActionBuilder служит единственным источником истины для генерации manifest.yaml, JSON Schema, CommandSpec и MCP ToolDescriptor.

2.  **Семантический и регистровый Fluent Query DSL (axioma_query_dsl + компилятор в axioma_data, \[UPSTREAM PR IN ERP-SDK\])**, предоставляющий нативные учётные операторы .asOf(validDate, knowledgeAt: ...), Register.balances(...) и Register.turnovers(...) и компилируемый в параметризованный SQL для PostgreSQL 19 и SQLite 3.46+ с автоматической защитой от удвоения сумм (fan-out / chasm trap) через CTE-предагрегацию<sup>6</sup>, статическим гейтом покрытия индексами (QueryCostGuard) и неотключаемой врезкой предикатов org_id + PDP в связке с PG FORCE ROW LEVEL SECURITY<sup>7</sup>.

3.  **Встроенный визуальный и AI-First конструктор AiFina Studio (\[NEW STUDIO MODULE\])**, разделяющий хранение на Zero-DDL контур (cst_entity_defs, cst_records, cst_lines, cst_ref_edges — мгновенное создание справочников и документов в runtime без блокирующих ALTER TABLE<sup>7</sup>) и физический контур партнёрских модулей (plg\_\<key\>\_\*) с онлайн-миграцией Promote to Module, изолированной песочницей (is_sandbox = 1), откатом версий за \< 10 мс и двусторонней синхронизацией в Git через хирургический AST-патчер StudioAstPatcher и реестр ключей ir_keys.json<sup>11</sup>.

При проектировании учтены два жёстких технологических ограничения стека по состоянию на декабрь 2026 года. Во-первых, команда Dart бессрочно приостановила работу над экспериментальными макросами (macros)<sup>13</sup>, поэтому axioma_dev_sdk 2.0 не использует макросы и опирается на reified generics, extension types, стабильные сборочные хуки Dart (hook/build.dart, введённые в Dart 3.10) и AOT-инструментарий axioma_cli<sup>3</sup>. Во-вторых, в PostgreSQL 18 и PostgreSQL 19 виртуальные вычисляемые колонки (VIRTUAL GENERATED) получили поддержку расширенной статистики планировщика, но физически не индексируются (в отличие от SQLite)<sup>15</sup>; поэтому Zero-DDL слой cst_records на PostgreSQL 19 комбинирует базовый индекс GIN (data_json jsonb_path_ops) (с ускоренным в PG 19 потоковым вакуумированием<sup>15</sup>) и фоновые частичные функциональные B-tree индексы (CREATE INDEX CONCURRENTLY с коротким lock_timeout)<sup>10</sup>.

## 1. Инженерный бенчмарк 9 западных платформ (Filament, Retool, Frappe, Salesforce, Shopify, Malloy/Drizzle и др.) против 1С

В таблице ниже сведена деконструкция 9 эталонных западных платформ и инструментальных экосистем (сгруппированных по каноническим классам бенчмарка) в прямом сопоставлении с классической платформой **1С:Предприятие 8.3 (Конфигуратор / EDT)** и технологией **1С:Предприятие.Элемент (v8–10)** по 12 инженерным осям. Для упоминаемой в одном ряду с Vercel v0 и Cursor среды Bolt открытая архитектурная спецификация внутреннего SDK в проверенных источниках отсутствует, поэтому в строке 9 эталон AI-Native генерации и MCP-инструментария разобран на первичных материалах Vercel v0, Laravel Boost и MCP-интеграций под Cursor / Claude Code<sup>20</sup>.

| **Платформа / Стек** | **(1) Модель описания сущностей** | **(2) Описание UI страниц, форм и таблиц** | **(3) Язык выборок и агрегаций** | **(4) Связь Visual No-Code и Code-First Git** | **(5) Изоляция кастомизаций при апгрейде ядра** | **(6) Защита от деградации UX** | **(7) Производительность в БД** | **(8) Локальный DX (CLI, тесты, hot-reload)** | **(9) Пригодность для генерации ИИ-агентом** | **(10) Мультитенантность кастомизаций** | **(11) Что берём в AiFina 2.0** | **(12) Какой антипаттерн отвергаем** |
|----|----|----|----|----|----|----|----|----|----|----|----|----|
| **1. FilamentPHP (v4 / v5)**<sup>24</sup> | PHP-модели Eloquent + миграции Laravel; метаданные UI-ресурсов в PHP-классах Resource<sup>27</sup>. | Единый граф Filament\Schemas\Schema в v5: объединяет Form, Infolist, Layout, Action (slideOver, модальные схемы) и унифицирует колонки таблиц в одно дерево<sup>24</sup>. | Eloquent Query Builder (PHP поверх SQL); нет встроенной защиты от chasm trap и регистровых срезов. | Только Code-First (PHP в Git); встроенного in-app визуального конструктора для бизнес-аналитика нет. | Регистраторы панелей и композиция схем; но кастомные Blade-шаблоны могут ломаться при мажорных релизах<sup>24</sup>. | Высокая консистентность по умолчанию, но разрешены extraAttributes() и сырые HTML/Blade-вставки<sup>24</sup>. | Пакетный stateless-рендеринг узлов Schema в v5 снижает накладные расходы Livewire, но stateful-замыкания \$get в колонках вызывают N+1 SQL<sup>24</sup>. | Мгновенный локальный цикл PHP/Artisan + Pest-тесты ресурсов, политик и экшенов<sup>26</sup>. | Высокая: компактные цепочки методов легко синтезируются LLM, особенно со схемой БД через Laravel Boost MCP<sup>22</sup>. | Ручная проверка tenant-скоупов; при десериализации моделей в Livewire часть свойств требует ручной перепроверки политик<sup>25</sup>. | Единое дерево Schema (поля ввода + read-only Infolist + таблицы + Action со slideOver и authorizationTooltip)<sup>24</sup>. | Произвольные серверные замыкания внутри колонок таблиц (источник N+1) и ручной контроль повторной авторизации состояния<sup>24</sup>. |
| **2. Retool, Windmill & Appsmith**<sup>30</sup> | Нет собственной учётной модели: внешние Datasources в Retool/Appsmith<sup>33</sup>; JSON Schema входов (.script.yaml) и ресурсы в Windmill<sup>35</sup>. | Визуальный холст + реактивные биндинги {{ Table1.selectedRow }} в Appsmith/Retool<sup>33</sup>; автоформы скриптов и графы OpenFlow в Windmill<sup>37</sup>. | Сырой SQL / REST / JS-трансформации в Retool и Appsmith<sup>31</sup>; скрипты TS/Bun, Python, Go и SQL в Windmill<sup>35</sup>. | Retool перешёл с YAML на JSX-подобный **Toolscript (.rsx)** без дефолтов и с координатами в .positions.json<sup>30</sup>; Appsmith пишет многофайловый JSON<sup>32</sup>; Windmill синхронизирует код + YAML через wmill sync pull / push и wmill-lock.yaml<sup>34</sup>. | Скрипты и воркфлоу Windmill изолированы lock-файлами<sup>39</sup>; JSON Appsmith жёстко привязан к своему рантайму без экспорта в чистый код<sup>40</sup>. | Слабая на визуальном холсте: аналитик может перегрузить экран десятками виджетов с произвольной сеткой координат<sup>31</sup>. | В Windmill durable-шаги step() / waitForApproval() не держат воркер<sup>35</sup>; в Retool/Appsmith скорость зависит от ручного SQL автора экрана. | В Windmill эталонный wmill script preview (прогон без деплоя)<sup>35</sup>; в Retool — Release Manager с откатом в 1 клик<sup>41</sup>. | Высокая в Windmill (открытая схема OpenFlow + скиллы)<sup>34</sup>; ограниченная в Retool (документация не рекомендует править .rsx руками вне конфликтов слияния<sup>31</sup>). | Изоляция через Spaces в Retool<sup>43</sup> и воркспейсы / promotionOverrides в Windmill<sup>44</sup>. | Реактивный граф зависимостей без спагетти-колбэков, опускание дефолтов при сериализации, Release Manager и чекпоинты сценариев waitForApproval<sup>30</sup>. | Сериализация пиксельных координат холста, запрет редактирования кода руками и зависимость двустороннего серверного Git-синка от закрытых флагов сборки<sup>31</sup>. |
| **3. Salesforce Platform & Agentforce Vibes**<sup>45</sup> | Разделение Standard Objects и Custom Objects (\_\_c) с namespace-префиксами пакетов в Metadata API<sup>47</sup>. | Lightning App Builder (FlexiPage), Dynamic Forms с условной видимостью полей/групп и компоненты LWC<sup>50</sup>. | SOQL / SOSL по графу объектов без произвольных JOIN, но без встроенных регистров накопления и двойной записи. | SFDX проект в Git ↔ Scratch Orgs / Sandboxes; доставка доработок версионируемыми Unlocked / Managed Packages<sup>45</sup>. | Эталонная в корпоративном SaaS: слоты FlexiPage, пространства имён и Permission Sets защищают кастомизации при апгрейдах ядра<sup>50</sup>. | Умеренная: дизайн-система SLDS удерживает стиль, но кастомные LWC позволяют перегрузить форму. | Zero-DDL мультитенантность: кастомные объекты хранятся без физического CREATE TABLE в универсальных таблицах с pivot-индексами MT_Relationships и MT_Name_Denorm<sup>48</sup>, что усложняет тяжёлую аналитику. | Облачно-ориентированный: для полноценной валидации метаданных требуются Scratch Orgs и Dev Hub<sup>45</sup>. | Высокая с **Agentforce Vibes 2.0**: двухфазный режим Plan / Act и Metadata API Context MCP, интроспектирующий реальную схему орга до генерации<sup>47</sup>. | Десятки тысяч тенантов с индивидуальной схемой метаданных работают на одном физическом кластере БД<sup>49</sup>. | Zero-DDL мультитенантность с таблицей рёбер ссылок (cst_ref_edges по принципу MT_Relationships), пакетные префиксы и двухфазный Plan → Act ИИ с интроспекцией схемы тенанта<sup>47</sup>. | Многословные россыпи XML-метаданных SFDX и невозможность запустить контрактные тесты за \< 500 мс офлайн без облачного орга<sup>47</sup>. |
| **4. ServiceNow Studio & Fluent SDK**<sup>11</sup> | Таблицы и колонки sys_metadata, описываемые декларативно на TypeScript DSL **ServiceNow Fluent (.now.ts)** (Table, StringColumn, Acl, BusinessRule)<sup>11</sup>. | Формы, списки и workspace-экраны платформы с двусторонней синхронизацией между UI инстанса и .now.ts<sup>11</sup>. | Серверный императивный GlideRecord / GlideAggregate в модулях src/server/<sup>11</sup>. | Честная двусторонняя синхронизация (Instance UI ↔ .now.ts) + манифест идентичности **keys.ts**, фиксирующий \$id и удаления при апгрейдах<sup>11</sup>. | Scoped-приложения с вендорным префиксом (x_vendor_app) и типизированные Extension Points (серверные, UI, клиентские)<sup>56</sup>. | Высокая в стандартных формах, слабее на кастомных UI Pages (риск потери ассетов бандла при переносе<sup>12</sup>). | Физические таблицы в выделенной БД каждого клиентского инстанса (single-tenant instance architecture). | now-sdk CLI на NPM + встроенные команды now-sdk explain (доки внутри пакета) и query к живому инстансу<sup>11</sup>. | Очень высокая: компактный TypeScript .now.ts специально очищен от шума системных полей (sys_updated_on, sys_mod_count) под потребление LLM<sup>58</sup>. | Изоляция отдельными инстансами БД (не подходит напрямую для многотысячного shared-table микробизнеса). | Двусторонняя синхронизация UI ↔ Fluent DSL, реестр ключей ir_keys.json (аналог keys.ts для безопасных удалений) и чтение документации ИИ из установленного SDK<sup>11</sup>. | Императивный курсорный обход GlideRecord вместо декларативного аналитического графа запросов<sup>11</sup>. |
| **5. Shopify Developer Platform**<sup>60</sup> | Фиксированное ядро + типизированные Metafields и кастомные сущности Metaobjects<sup>65</sup>. | **UI Extensions (2026-01+)** на remote-dom (Preact + веб-компоненты **Polaris s-\*** без Shadow DOM), жёсткий лимит ≤ 64 KB gzip на расширение<sup>61</sup>. | Версионированный GraphQL Admin API с расчётом стоимости запроса в очках (requestedQueryCost, блок MAX_COST_EXCEEDED)<sup>62</sup>. | Code-First (shopify.extension.toml + TS/Rust в Git), а редактируемые мерчантом правила хранятся как данные в Metaobjects без редеплоя кода<sup>62</sup>. | Эталонная: расширения рендерятся строго в разрешённых target-точках, а API версионируется поквартально (2026-10)<sup>61</sup>. | Абсолютная: сторонний разработчик физически лишён доступа к произвольному DOM/CSS и не может сломать UX или скорость хоста<sup>61</sup>. | **Shopify Functions** исполняются как детерминированный **WebAssembly** (≤ 256 kB бинарник, 10 MB линейной памяти, 512 kB стека, лимит **11 млн инструкций** на корзину до 200 строк, \< 5 мс по данным вендора, 0 сети/часов/рандома)<sup>63</sup>. | Мгновенный shopify app dev, локальный function-runner с профилированием инструкций для Speedscope и реплеем продовых входов<sup>63</sup>. | Очень высокая: **Shopify AI Toolkit + MCP** валидирует GraphQL-запросы, toml и код расширений по официальным схемам до деплоя<sup>62</sup>. | Глобальная мультитенантность: до 25 активных Wasm-функций на тип расширения на каждый магазин в едином облаке<sup>67</sup>. | Жёсткий дизайн-контракт без кастомного CSS/HTML, детерминированный Wasm-песочник с бюджетом инструкций для синхронных хуков, бюджет стоимости запроса и схемная валидация в MCP<sup>61</sup>. | Безальтернативный потолок 11M инструкций без штатного асинхронного контура для тяжёлых расчётов<sup>64</sup>. |
| **6. Frappe v15/16 Studio, Twenty CRM & Directus**<sup>71</sup> | JSON-описания DocType / Custom Field в Frappe<sup>71</sup>; коллекции и поля в Directus<sup>76</sup>; строки таблиц objectMetadata и fieldMetadata в PostgreSQL у Twenty<sup>72</sup>. | Автогенерация форм/списков по DocType + визуальный **Frappe Studio** (блоки, слоты и .ts скрипты)<sup>74</sup>; автогенерация UI и живой GraphQL-схемы в Twenty<sup>72</sup>. | Python ORM в Frappe; динамическая сборка GraphQL-резолверов и фильтров на лету из кэша метаданных (TypeMapperService) в Twenty<sup>72</sup>. | В Frappe developer_mode: 1 и export-fixtures пишут JSON на диск, а bench watch-studio синхронизирует JSON страниц с БД без миграций<sup>74</sup>; в Twenty и Directus — runtime-первичность в БД<sup>72</sup>. | В Twenty разделены Standard, Custom и Remote Objects<sup>78</sup>; в Frappe fixtures и Property Setter бывают хрупкими на системных DocType (часть ядра закрыта от правок через UI<sup>79</sup>). | В DocType базовые формы аккуратны, но флаг Ignore XSS Filter в Frappe и скрытие полей CSS-инъекциями в Directus несут риски<sup>71</sup>. | В Directus и Frappe изменение полей мутирует схему таблицы БД (ALTER TABLE в Directus выполняется даже до before-хука<sup>73</sup>); Twenty плодит отдельную PG-схему workspace\_{uuid} на воркспейс с блокировкой WORKSPACE_SCHEMA_DDL_LOCKED<sup>72</sup>. | Тяжёлые серверные стеки: ни Frappe (frappe-bench), ни Twenty (Postgres + Redis + NestJS) не поддерживают лёгкий single-binary или SQLite fallback<sup>72</sup>. | Высокая для UI в Frappe Studio за счёт пакета studio-app-building для Claude Code / Cursor и живого вотчера JSON<sup>74</sup>. | БД-на-сайт в Frappe и схема-на-тенанта в Twenty ограничивают плотность мультитенантного кластера и блокируют офлайн-SQLite<sup>72</sup>. | Декларативные атрибуты поля (fetch_from, depends_on, allow_on_submit, in_standard_filter), идею Virtual DocType и мгновенный файловый вотчер для ИИ<sup>71</sup>. | Прямой ALTER TABLE в runtime при клике в браузере, модель workspace\_{uuid} в PG и отсутствие синхронизации удалений с диска<sup>72</sup>. |
| **7. Airtable Interface Designer & Notion Databases**<sup>83</sup> | Визуальные реляционные таблицы, двусторонние Linked Records и единый источник истины с множественными проекциями в Airtable и Notion<sup>83</sup>. | 9 фиксированных архетипов страниц в **Airtable Interface Designer** (Dashboard, Record review, Form, переиспользуемые Record detail)<sup>84</sup>; представления Grid / Kanban / Calendar в Notion<sup>83</sup>. | Визуальные конструкторы условий фильтрации, группировок, формул и Rollup-агрегаций по связанным записям без написания SQL<sup>83</sup>. | Чистый облачный No-Code без двусторонней синхронизации схемы и интерфейсов в Git-репозиторий разработчика. | Высокая внутри платформы: удаление поля с макета Record detail не удаляет колонку из исходной таблицы БД<sup>84</sup>. | Эталонная для бизнес-пользователя: бухгалтер за 2 минуты собирает рабочий экран из 9 архетипов, а операторы с ролью Interface-only физически не видят «сырую простыню» таблиц<sup>85</sup>. | Хороша на тысячах строк, но при безконтрольном размножении таблиц и формул отделы превращают базу в разрозненную электронную таблицу<sup>87</sup>. | Отсутствует локальный CLI, офлайн-БД или unit-тестирование бизнес-правил в IDE. | Хороша для генерации экранных конфигураций внутри облака, но неприменима для написания проверяемых тиражных ERP-пакетов. | Облачная shared-инфраструктура, однако в Airtable права на редактирование поля не скрывают само поле на уровне базовой таблицы, а настраиваемые пользователем фильтры не являются границей безопасности<sup>86</sup>. | Сборка экранов из строгого набора готовых архетипов, переиспользование Record detail макетов и разграничение фильтра записей страницы от ролевой видимости групп полей<sup>84</sup>. | Клиентское скрытие полей без жёсткого серверного PDP и превращение учётного ядра в неконтролируемую «таблицу без инвариантов»<sup>86</sup>. |
| **8. Malloy + Drizzle ORM, Kysely & Prisma**<sup>6</sup> | Schema-as-Code в TypeScript у **Drizzle** (единый источник типов и миграций), типизированные интерфейсы БД у **Kysely**, кастомная DSL-схема у **Prisma**<sup>90</sup>; семантические source с primary_key у **Malloy**<sup>91</sup>. | Не являются UI-фреймворками (работают как типизированный слой данных и аналитики под любым UI). | **Malloy** сохраняет иерархический граф связей (join_one, join_many, join_cross), требует явной локальности агрегатов (source.sum(x)) и автоматически устраняет fan-out / chasm trap<sup>89</sup>. | 100% Code-First AST: переименование колонки в схеме мгновенно ловится компилятором на этапе сборки до деплоя<sup>90</sup>. | Полная статическая типобезопасность проекций, nullability и связей между версиями пакетов<sup>90</sup>. | Не применимо напрямую к визуальному слою. | Компиляция графа в оптимальный диалектный SQL (PG / SQLite) с CTE-предагрегацией ветвей 1:N (в производственном кейсе на PG — ускорение с 20 с до 450 мс и отказ от дисковых Temp Files<sup>6</sup>). | Мгновенный автокомплит редактора, диалектно-агностичные билдеры и --dry-run инспекция сгенерированного SQL<sup>90</sup>. | Максимальная для слоя данных: типизированный DSL устраняет класс тихих ошибок зерна (grain errors), характерных для генерации сырого Text-to-SQL моделями<sup>90</sup>. | Интегрируется с кодогенераторами RLS-политик (например, PermDock для Drizzle и Prisma 8<sup>9</sup>). | Графовые соединения joinOne / withChildAggregates с контролем первичного ключа, обязательную локальность агрегатов Malloy и Schema-as-Code эргономику Drizzle<sup>89</sup>. | Неконтролируемые плоские LEFT JOIN нескольких табличных частей перед SUM() и кастомные проприетарные языки схем вне основного языка SDK<sup>6</sup>. |
| **9. Vercel v0, Laravel Boost & Cursor MCP SDKs**<sup>20</sup> | Строгие компонентные реестры (shadcn/ui в v0<sup>94</sup>) и интроспекция живой схемы таблиц/индексов/FK через MCP (database-schema в Boost<sup>22</sup>). | Декларативная сборка экранов из атомарных дизайн-примитивов с потоковым рендерингом превью в изолированной песочнице (Vercel Sandbox<sup>20</sup>). | В Boost ИИ-агент проверяет гипотезы read-only инструментом database-query на локальных данных вместо угадывания<sup>22</sup>. | Прямая генерация чистого кода репозитория + автоустановка правил проекта (.ai/rules, CLAUDE.md, AGENTS.md) одной CLI-командой<sup>22</sup>. | Версионно-привязанный поиск по документации (search-docs в Boost фильтрует доки точно по версиям из composer.lock<sup>22</sup>). | Высокая в v0 за счёт жёсткой опоры на токенизированную библиотеку компонентов вместо произвольной вёрстки с нуля<sup>94</sup>. | Определяется целевым стеком; локальная проверка запросов через MCP предотвращает слепые запросы без индексов<sup>22</sup>. | Stateless-протокол MCP (2026-07-28 spec<sup>21</sup>), доступ агента к last-error / логам и песочницам превью<sup>20</sup>. | Спроектированы специально под LLM-синтез с первой попытки без галлюцинаций устаревших API<sup>20</sup>. | Авторизованные удалённые и локальные MCP-серверы с наследованием прав субъекта по OAuth<sup>21</sup>. | Версионно-точные доки внутри SDK, автогенерация CLAUDE.md/MCP-конфига при создании модуля, доступ ИИ к last-error и локальному плану запроса<sup>22</sup>. | Подключение десятков шумных MCP-инструментов одновременно (превышение порога ~20 активных тулов снижает точность агента<sup>46</sup>). |
| **10. 1С:Предприятие 8.3 (Конфигуратор / EDT)**<sup>1</sup> | Дерево метаданных (Справочники, Документы, Регистры) в монолитном бинарнике или тысячах XML-файлов выгрузки<sup>96</sup>. | «Управляемые формы»: расщепление каждого поля на реквизит объекта, реквизит формы и элемент формы + тяжёлый клиент-серверный обмен контекстом. | Строковый кириллический псевдо-SQL (ВЫБРАТЬ ... ПОМЕСТИТЬ ВТ ... ИНДЕКСИРОВАТЬ ПО) с виртуальными таблицами регистров<sup>2</sup>. | Жёсткий разрыв: визуальный редактор плодит многословный XML, а Конструктор запроса отказывается даже открывать запрос с синтаксической ошибкой<sup>97</sup>. | Болезненная: снятие с поддержки с ручным обновлением .cfu либо расширения (Исправление / Адаптация / Дополнение), не защищённые от взаимных коллизий при перехватах<sup>1</sup>. | Низкая при кастомизации: типовые формы обрастают десятками пользовательских кнопок, вкладок и каскадом модальных окон. | Физические таблицы итогов регистров ускоряют чтение остатков, но сериализуют запись при конкурентном проведении; забытый индекс ВТ вызывает деградацию СУБД<sup>2</sup>. | Крайне тяжёлый: Eclipse-среда EDT требует **от 8 до 16+ ГБ ОЗУ** на крупных конфигурациях<sup>96</sup>; нет изолированных тестов за \< 500 мс без живой ИБ. | Низкая: XML-выгрузка раздувает контекстное окно LLM, динамическая типизация BSL скрывает ошибки до рантайма, требуются внешние костыли индексации<sup>100</sup>. | Разделители областей данных в монолитной БД с тяжёлой реорганизацией таблиц при обновлениях<sup>98</sup>. | Учётную предметную семантику: цепочку «Первичный документ → Движения → Регистры остатков/оборотов с периодическими чекпоинтами итогов»<sup>99</sup>. | Строковый псевдо-SQL с ручными ВТ, XML-простыни метаданных, перехваты &Вместо, динамическую типизацию и прожорливую IDE<sup>1</sup>. |
| **11. 1С:Предприятие.Элемент (v8–10)**<sup>2</sup> | Текстовые YAML-файлы проекта (ВидЭлемента: Справочник, Реквизиты), компилируемые в таблицы PostgreSQL и встроенные типы<sup>100</sup>. | Декларативные формы в YAML + жёсткое разделение контекстов аннотациями @НаКлиенте и @НаСервере в браузерной Web IDE<sup>100</sup>. | Двуязычный строковый язык запросов, сохранивший ручные временные таблицы (СОЗДАТЬ ВРЕМЕННУЮ ТАБЛИЦУ / ИНДЕКСИРОВАТЬ ПО) и виртуальные таблицы<sup>2</sup>. | Нативный Git и читаемый YAML<sup>100</sup>; для работы ИИ-агентов энтузиасты пишут внешние Python-скрипты генерации YAML/XBSL<sup>103</sup>. | Модульность @ВПроекте чище классической 1С, но ориентирована на фронт-офисы, витрины и мини-решения, а не на безопасный мультитенантный ERP-маркетплейс<sup>100</sup>. | Современнее «Такси», но отсутствует математический 2D-бюджет композиции и строгая слотовая изоляция сторонних расширений. | Автоиндексы в PostgreSQL + разделение легковесной ссылки \*.Ссылка и полного \*.Объект (однако явный вызов ЗагрузитьОбъект() в цикле чреват N+1<sup>100</sup>). | Быстрее EDT, поддерживает Docker и VS Code плагин (vscode-xbslplugin), но официальная документация закрыта за спецаккаунтом с ожиданием 3–7 дней<sup>100</sup>. | Средняя: статическая типизация, generics (Массив\<Строка\>) и ?-nullability удобнее BSL, но нишевый язык с типом-лазейкой неизвестно бедно представлен в обучающих корпусах LLM<sup>100</sup>. | Контейнерная/облачная поставка отдельных приложений без Zero-DDL движка кастомизации тенантов и без офлайн-SQLite. | Статическое разделение легковесного типизированного указателя Ref\<T\> и полной сущности Record\<T\> на уровне системы типов<sup>100</sup>. | Закрытый проприетарный язык скриптов с лазейкой динамической типизации неизвестно и сохранение текстового языка запросов с ВТ<sup>2</sup>. |

### Архитектурный синтез бенчмарка для AiFina 2.0

Сопоставление одиннадцати архитектур выявляет четыре инженерных принципа, закладываемых в основу Developer Platform & Customization Studio:

1.  **Канонический IR + реестр идентичности узлов вместо «сырого JSON холста».** Причина, по которой визуальные low-code конструкторы (Appsmith, ранний Retool на YAML) превращаются в «односторонний билет» при попытке подключить программистов и Git, заключается в сериализации координат холста и дефолтных свойств виджетов<sup>30</sup>. Наиболее зрелое решение этой проблемы продемонстрировано в **ServiceNow Fluent (.now.ts + keys.ts)**: декларативное ядро приложения выражается чистыми вызовами типизированных конструкторов в коде, серверная логика изолирована в обычных модулях, а отдельный реестр keys.ts связывает стабильные идентификаторы узлов с исходным кодом, позволяя системе отличать переименование от намеренного удаления при обновлении<sup>11</sup>. В AiFina 2.0 эта модель поднимается на более строгий уровень за счёт связки AxiomaIR + ir_keys.json + AST-патчера Dart 3.13.

2.  **Единый компонентный граф UI (Filament v5 Schema) под жёстким ограничителем (Shopify 2026-01 + AXF).** Унификация форм ввода, read-only карточек (Infolist), колонок таблиц и действий (Action с боковыми шторками slideOver) в единое дерево Schema в Filament v5 обеспечивает высочайшую скорость разработки на коде<sup>24</sup>. Одновременно документация по безопасности и производительности Filament v5 показывает два узких места: серверные замыкания внутри колонок ломают пакетный stateless-рендеринг (порождая N+1 запросы)<sup>24</sup>, а кастомные действия и inline-колонки требуют ручного вызова политик авторизации<sup>26</sup>. Соединяя эргономику Schema с политикой нулевого доверия к UI сторонних расширений из Shopify (0 кастомного HTML/CSS, жёсткие лимиты размера и слотов<sup>61</sup>) и реактивным клиентским AST axioma_utils/src/expr/ (\[EXISTING SDK\]), AiFina 2.0 исключает как визуальную деградацию экранов, так и обход PDP.

3.  **Запрет runtime ALTER TABLE в пользу двухконтурного хранения (Zero-DDL cst\_\* + plg\_\*).** Выполнение ALTER TABLE при клике администратора в браузере (подход Directus и Frappe<sup>73</sup>) смертельно опасно на разделяемой мультитенантной базе PostgreSQL: ожидание блокировки ACCESS EXCLUSIVE позади одного долгого запроса выстраивает очередь блокировок и за секунды исчерпывает пул соединений всего кластера<sup>10</sup>. Альтернатива Twenty CRM с отдельной схемой workspace\_{uuid} на каждого клиента лишает платформу совместимости с локальным Standalone SQLite и плохо масштабируется при росте числа тенантов<sup>72</sup>. Поэтому AiFina 2.0 разделяет мгновенные доработки тенанта в универсальных типизированных таблицах cst\_\* (Zero-DDL) и физические таблицы plg\_\<key\>\_\* для тиражных модулей RegHub.

4.  **Графовый язык аналитики с контролем зерна вместо текстовых запросов 1С и сырого Text-to-SQL.** Даже в «1С:Элемент» сохранился текстовый язык запросов с ручными временными таблицами<sup>2</sup>. Между тем аудит аналитических запросов BIRD-FanOut (ноябрь 2026) демонстрирует, что при работе с плоским SQL без явной модели первичных ключей и кардинальности связей и люди, и LLM регулярно порождают ошибки зерна (fan-out и chasm trap), возвращающие правдоподобные, но завышенные суммы без единого исключения СУБД<sup>93</sup>. Перенос семантики join_one / join_many и локальности агрегатов из **Malloy**<sup>89</sup> в типизированный Dart DSL закрывает этот класс ошибок компилятором.

## 2. Архитектура единого представления AxiomaIR (Двунаправленный мост Visual Studio ↔ AI ↔ Code SDK)

Пакет **packages/erp-sdk/contracts/axioma_ir** (\[UPSTREAM PR IN ERP-SDK\]) вводит единое промежуточное представление **AxiomaIR v2.0**, которое служит каноническим языком обмена между визуальным холстом AiFina Studio, генератором StudioVibeAgent, кодовым axioma_dev_sdk 2.0 и исполняемым рантаймом хоста.

> Фрагмент кода
>
> flowchart LR\
> subgraph Studio\["AiFina Studio (In-App: Аналитик и Внедренец)"\]\
> VC\["Visual Canvas (Формы, Таблицы, Справочники, Документы)"\]\
> VB\["AI Vibe-Builder (Plan -\> Act Constrained Synthesis)"\]\
> SB\["Overlay Sandbox (is_sandbox = 1 Preview)"\]\
> end\
> \
> subgraph CoreIR\["Единое ядро AxiomaIR v2.0 (contracts/axioma_ir)"\]\
> IR\["AxiomaIrBundle (Канонический JSON / Sealed Dart AST)"\]\
> KEYS\["IrKeyLedger (ir_keys.json: Стабильные UUID узлов)"\]\
> GATES\["4 Инвариантных Гейта (AXF Budget, Ref Lock, GL Balance, QueryCost)"\]\
> end\
> \
> subgraph ProCode\["Code-First Контур (IDE + Cursor / Claude Code)"\]\
> SDK\["Fluent Dart 3.13 SDK (axioma_dev_sdk 2.0)"\]\
> HOOKS\["Pro-Code Hooks (PostingContributor, Validators, Adapters)"\]\
> MCP\["axioma_dev_mcp + axioma_cli (studio pull / push / test)"\]\
> end\
> \
> subgraph Runtime\["Исполняемое ядро AiFina Host (Cloud PG 19 и Offline SQLite)"\]\
> AXF\["axioma_ui (Рендерер AXF v1 + 2D Budget Guard)"\]\
> DATA\["axioma_data (cst\_\* Zero-DDL + plg\_\* + Fluent SQL Compiler)"\]\
> BUS\["CommandBus + PDP + AgenTools + Wasm Hook Runner"\]\
> end\
> \
> VC \<--\>\|"Lossless Patch"\| IR\
> VB --\>\|"JSON Schema Guided"\| IR\
> IR --\> GATES\
> GATES --\> SB\
> IR \<--\>\|"StudioAstPatcher (Двусторонний синк)"\| SDK\
> KEYS \<--\> IR\
> KEYS \<--\> SDK\
> HOOKS --\>\|"Symbol Handle + Wasm"\| IR\
> MCP \<--\> SDK\
> MCP \<--\> IR\
> GATES --\>\|"Publish vN / .afpkg"\| AXF\
> GATES --\>\|"Publish vN / .afpkg"\| DATA\
> GATES --\>\|"Publish vN / .afpkg"\| BUS

### 2.1. Двухуровневая модель AxiomaIR: Декларативное ядро и Pro-Code Extension Points

Чтобы визуальный конструктор никогда не превращался в «игрушку отдельно от кода», а сложный код разработчика не ломался при открытии экрана аналитиком, AxiomaIR разделяет модуль на два строго типизированных уровня.

Первый уровень — **Декларативное ядро (100% двунаправленное Visual Studio ↔ AI Studio ↔ Fluent Dart SDK)**. Оно описывает структуру данных, экранов, аналитики и оркестрации через замкнутую иерархию sealed class узлов в Dart: CatalogSpec, DocumentSpec (с коллекциями строк LineCollectionSpec, нумератором, графом статусов, привязками шаблонов печати Typst и простыми шаблонными проводками DeclarativePostingRule), FieldSpec, RegisterSpec, AxfPageSpec, SemanticReportSpec и ScenarioSpec (AgenTools Scenario). Все вычисляемые значения по умолчанию, условия обязательности и правила видимости внутри этого ядра записываются исключительно на безопасном типизированном AST выражений axioma_utils/src/expr/ (\[EXISTING SDK\]). При сериализации AxiomaIR в JSON (как и в Retool Toolscript<sup>30</sup>) все поля со значениями по умолчанию опускаются, а списки упорядочиваются детерминированно, что даёт компактные диффы в Git и минимальный расход токенов контекста у LLM.

Второй уровень — **Программные хуки бизнес-логики (Pro-Code Extension Points)**. Нетривиальные алгоритмы расчёта партионной или средневзвешенной себестоимости, сложные бухгалтерские проводки (PostingContributor), кросс-документные проверки (ValidationHook) и вызовы внешних систем (IntegrationPort) пишутся на чистом Dart ^3.13.0 в каталоге lib/src/hooks/ и компилируются в детерминированный WebAssembly-артефакт module_hooks.wasm<sup>65</sup>. Внутри AxiomaIR такой хук представлен неизменяемой ссылкой ProCodeHookRef с указанием символа Dart, точки экспорта Wasm, списка затрагиваемых регистров и лимита инструкций. Когда аналитик открывает такой документ в браузерном AiFina Studio, конструктор отображает защищённый информационный блок **«Программное правило проведения SDK (WaybillPostingContributor)»**: аналитик может свободно добавлять новые пользовательские поля, переставлять секции формы, менять колонки списка или править макет печатной формы Typst, но не может повредить или перезаписать алгоритм на Dart.

### 2.2. Протокол сохранения идентичности IrKeyLedger и хирургический StudioAstPatcher

Двусторонняя синхронизация между визуальным редактором и Git-репозиторием строится на двух компонентах в axioma_cli (\[UPSTREAM PR IN ERP-SDK\]), развивающих архитектуру keys.ts из ServiceNow SDK<sup>11</sup>:

1.  **Реестр идентичности ir_keys.json (IrKeyLedger):** при создании любого объекта (catalog, document, field, line_collection, register, page, slot, action) ему выдаётся постоянный IrUid (UUIDv7), фиксируемый в файле ir_keys.json. Если разработчик переименовывает программный ключ поля в Dart-коде, сохраняя IrUid, сборщик распознаёт операцию RENAME без потери данных. Если же декларация удалена из кода, но её IrUid присутствует в ir_keys.json, сборщик детерминированно фиксирует намеренное удаление и запускает проверку ссылочной блокировки (cst_ref_edges) с переводом поля в deprecated_readonly<sup>11</sup>.

2.  **Хирургическое обновление исходников StudioAstPatcher:** команда axioma studio pull не перегенерирует .dart-файлы с нуля. Используя официальный пакет analyzer из Dart SDK, StudioAstPatcher строит синтаксическое дерево файла, находит целевой вызов CatalogDef, DocumentDef или PageDef, точечно патчит только изменившиеся аргументы декларативного ядра (например, добавленное аналитиком в Studio поле или изменённый список колонок TableBuilder) и форматирует затронутый узел по правилам Dart 3.13<sup>3</sup>, полностью сохраняя комментарии, импорты и соседний бизнес-код программиста.

### 2.3. Каноническая JSON/AST-схема узлов AxiomaIR v2.0

Ниже приведена нормативная структура пакета AxiomaIrBundle (валидируемая по JSON Schema Draft 2020-12 и изоморфно маппируемая в sealed class AxiomaIrNode в пакете axioma_ir):

> JSON
>
> {\
> "\$schema": "https://schemas.aifina.ru/ir/v2.0/axioma-ir.schema.json",\
> "irVersion": "2.0.0",\
> "package": {\
> "key": "plg_fleet",\
> "version": "1.2.0",\
> "storageTier": "plugin_physical",\
> "title": { "ru": "Управление спецтехникой и ГСМ" },\
> "permissions": \[\
> {\
> "id": "fleet.waybill.read",\
> "title": "Просмотр автопарка и путевых листов",\
> "defaultRoles": \["owner", "chief_accountant", "primary_accountant"\]\
> },\
> {\
> "id": "fleet.waybill.post",\
> "title": "Проведение путевых листов в регистры и ГК",\
> "defaultRoles": \["chief_accountant", "primary_accountant"\]\
> }\
> \]\
> },\
> "keyLedgerRef": "./ir_keys.json",\
> "catalogs": \[\
> {\
> "uid": "01938a10-0001-7000-8000-000000000001",\
> "specType": "CatalogSpec",\
> "key": "special_equipment",\
> "temporalMode": "effectiveDated",\
> "codePolicy": { "prefix": "ТЕХ-", "length": 5, "uniquePerOrg": true },\
> "displayTemplate": "{code} — {name} ({plate_number})",\
> "fields": \[\
> { "uid": "01938a10-0002-7000-8000-000000000002", "specType": "FieldSpec", "key": "plate_number", "dataType": "string", "maxLength": 20, "required": true, "indexed": true },\
> { "uid": "01938a10-0003-7000-8000-000000000003", "specType": "FieldSpec", "key": "base_norm_per_100km", "dataType": "quantity", "scale": 3, "required": true },\
> { "uid": "01938a10-0004-7000-8000-000000000004", "specType": "FieldSpec", "key": "fuel_item_id", "dataType": "ref", "targetEntity": "core.item", "required": true }\
> \]\
> }\
> \],\
> "registers": \[\
> {\
> "uid": "01938a10-0010-7000-8000-000000000010",\
> "specType": "RegisterSpec",\
> "key": "fuel_balances",\
> "kind": "accumulation_balance",\
> "checkpointGrain": "month",\
> "dimensions": \[\
> { "key": "vehicle_id", "dataType": "ref", "targetEntity": "plg_fleet.special_equipment" },\
> { "key": "fuel_item_id", "dataType": "ref", "targetEntity": "core.item" }\
> \],\
> "resources": \[\
> { "key": "liters", "dataType": "quantity", "scale": 3 },\
> { "key": "cost_amount", "dataType": "money" }\
> \]\
> }\
> \],\
> "documents": \[\
> {\
> "uid": "01938a10-0020-7000-8000-000000000020",\
> "specType": "DocumentSpec",\
> "key": "waybill",\
> "numerator": { "prefix": "ПЛ-", "periodicity": "year", "length": 7 },\
> "states": \["draft", "posted", "reversed"\],\
> "headerFields": \[\
> { "uid": "01938a10-0021-7000-8000-000000000021", "specType": "FieldSpec", "key": "vehicle_id", "dataType": "ref", "targetEntity": "plg_fleet.special_equipment", "required": true, "indexed": true },\
> { "uid": "01938a10-0022-7000-8000-000000000022", "specType": "FieldSpec", "key": "driver_id", "dataType": "ref", "targetEntity": "core.employee", "required": true },\
> { "uid": "01938a10-0023-7000-8000-000000000023", "specType": "FieldSpec", "key": "is_winter_season", "dataType": "boolean", "defaultExpr": "false" },\
> { "uid": "01938a10-0024-7000-8000-000000000024", "specType": "FieldSpec", "key": "winter_surcharge_pct", "dataType": "decimal", "scale": 2, "defaultExpr": "0.00" }\
> \],\
> "lineCollections": \[\
> {\
> "uid": "01938a10-0025-7000-8000-000000000025",\
> "key": "routes",\
> "fields": \[\
> { "uid": "01938a10-0026-7000-8000-000000000026", "specType": "FieldSpec", "key": "route_name", "dataType": "string", "maxLength": 200, "required": true },\
> { "uid": "01938a10-0027-7000-8000-000000000027", "specType": "FieldSpec", "key": "distance_km", "dataType": "quantity", "scale": 2, "required": true },\
> { "uid": "01938a10-0028-7000-8000-000000000028", "specType": "FieldSpec", "key": "actual_liters", "dataType": "quantity", "scale": 3, "required": true }\
> \]\
> }\
> \],\
> "posting": {\
> "mode": "pro_code",\
> "proCodeHook": {\
> "hookId": "waybill_posting",\
> "dartSymbol": "package:plg_fleet/fleet_management_module.dart#waybillPosting",\
> "wasmExport": "post_waybill_v1",\
> "targetRegisters": \["plg_fleet.fuel_balances", "core.gl_rsbu"\],\
> "maxInstructions": 10000000\
> }\
> },\
> "printTemplates": \[\
> { "hookSlug": "waybill_es_4p", "title": "Путевой лист (Форма № 4-П)", "typstPath": "assets/typst/waybill_4p.typ" }\
> \]\
> }\
> \],\
> "pages": \[\
> {\
> "uid": "01938a10-0030-7000-8000-000000000030",\
> "specType": "AxfPageSpec",\
> "key": "waybills_workspace",\
> "archetype": "detail-split",\
> "sourceEntity": "plg_fleet.waybill",\
> "navSection": "operations",\
> "visibleExpr": "hasPerm('fleet.waybill.read')"\
> }\
> \],\
> "reports": \[\
> {\
> "uid": "01938a10-0040-7000-8000-000000000040",\
> "specType": "SemanticReportSpec",\
> "key": "fuel_norm_variance_report",\
> "navSection": "analytics"\
> }\
> \],\
> "scenarios": \[\]\
> }

## 3. Спецификация Fluent Code-First SDK (axioma_dev_sdk 2.0: Модули, Справочники, Документы, Проводки, AXF-экраны)

Публичный пакет **axioma_dev_sdk 2.0** (\[UPSTREAM PR IN ERP-SDK\]) заменяет ручное написание JSON/YAML-манифестов и нетипизированных Object?-обработчиков из ExamplePlugin строго типизированным декларативным конструктором на Dart ^3.13.0.

### 3.1. Публичные сигнатуры билдеров SDK 2.0 и автоматическая кодогенерация контрактов

Четыре базовых столпа axioma_dev_sdk 2.0 связывают код модуля с рантаймом erp-sdk:

| **Компонент SDK 2.0** | **Публичная сигнатура в package:axioma_dev_sdk** | **Что автоматически генерирует / гарантирует в erp-sdk** |
|----|----|----|
| **1. Сборщик модуля** | AxiomaModuleBuilder(key:, version:, title:) с методами ..permissions(...), ..catalog(...), ..register(...), ..document(...), ..page(...), ..slot(...), ..report(...), ..scenario(...) | В hook/build.dart и axioma build извлекает AxiomaIrBundle, валидирует и генерирует канонический manifest.yaml (под \[EXISTING SDK\] ModuleManifestParser), ir_keys.json и миграции Drift для таблиц plg\_\<key\>\_\*<sup>14</sup>. |
| **2. Справочники и Документы** | CatalogDef\<T\> и DocumentDef\<TDoc, TLine\> (для одной ТЧ) / DocumentDef.composite\<TDoc\> (для нескольких ТЧ) + PostingContributor\<TDoc\> + TypstTemplateDef\<TDoc\> | Строгие идентификаторы на extension type const<sup>5</sup>, предзагрузка prefetch перед проведением (0 N+1 запросов), атомарная проверка баланса проводок РСБУ (Дт == Кт в Money) и конвейер печати Hook → Context Resolver (с \_org и DTCG-токенами) → Typst PDF<sup>113</sup>. |
| **3. Конструкторы экранов AXF** | PageDef, FormBuilder\<TDoc\>, TableBuilder\<TDoc\>, ActionBuilder\<TTarget, TInput, TOut\> | Компиляция напрямую в дерево AXF v1 (\[EXISTING SDK\]) со статической проверкой 2D-бюджета композиции (D37–D39), реактивными правилами RxExpr\<bool\> (исполняются на клиенте в reactive_forms без серверных колбэков<sup>33</sup>) и шторками .slideOver() вместо каскада модалок<sup>25</sup>. |
| **4. Команды и ИИ-инструменты** | Автоматический вывод CommandSpec\<TIn, TOut\> и MCP ToolDescriptor из каждого зарегистрированного CatalogDef, DocumentDef и ActionBuilder | Регистрация в CommandBus с проверкой PDP (axioma_authz), дедупликацией по IdempotencyKey и готовой JSON Schema для вызова как из UI, так и ИИ-агентом через AgenTools (ToolPort) без единой строки бойлерплейта. |

### 3.2. Полный эталонный пример кода на Dart 3.13 (FleetManagementModule)

Ниже представлен полный, осмысленный и самодостаточный модуль управления спецтехникой и ГСМ (FleetManagementModule), включающий справочник Спецтехника, регистр остатков ГСМ, документ ПутевойЛист с табличной частью маршрутов, печатной формой Typst и проведением в регистр накопления и на счета РСБУ 20 / 10.03, рабочий экран detail-split, шторку действия телематики и аналитический отчёт расхода топлива:

> Dart
>
> // lib/fleet_management_module.dart\
> // SDK constraint: ^3.13.0 \| axioma_dev_sdk: ^2.0.0 \[UPSTREAM PR IN ERP-SDK\]\
> import 'package:axioma_contracts/axioma_contracts.dart';\
> import 'package:axioma_dev_sdk/axioma_dev_sdk.dart';\
> import 'package:axioma_query_dsl/axioma_query_dsl.dart';\
> \
> // 1. Zero-cost строгие идентификаторы (Dart Extension Types + const Primary Constructors)\
> extension type const VehicleId(String value) implements EntityId {}\
> extension type const WaybillId(String value) implements EntityId {}\
> \
> // 2. Неизменяемые доменные модели на первичных конструкторах Dart 3.13\
> class const Vehicle(\
> final VehicleId id,\
> final String code,\
> final String name,\
> final String plateNumber,\
> final Quantity baseNormPer100Km,\
> final CoreItemId fuelItemId,\
> final CoreCostCenterId costCenterId,\
> );\
> \
> class const WaybillRouteLine(\
> final int lineNo,\
> final String routeName,\
> final Quantity distanceKm,\
> final Quantity actualLiters,\
> );\
> \
> class const Waybill(\
> final WaybillId id,\
> final String docNumber,\
> final BusinessDate businessDate,\
> final DocStatus status,\
> final VehicleId vehicleId,\
> final CoreEmployeeId driverId,\
> final bool isWinterSeason,\
> final Decimal winterSurchargePct,\
> final List\<WaybillRouteLine\> lines,\
> );\
> \
> // 3. Декларация разрешений модуля (автоматически попадают в PDP axioma_authz и manifest.yaml)\
> abstract final class FleetPerms {\
> static const read = PermissionDef(\
> 'fleet.waybill.read',\
> title: 'Просмотр спецтехники и путевых листов',\
> defaultRoles: \[.owner, .chiefAccountant, .primaryAccountant\],\
> );\
> static const edit = PermissionDef(\
> 'fleet.waybill.edit',\
> title: 'Создание и редактирование путевых листов',\
> defaultRoles: \[.chiefAccountant, .primaryAccountant\],\
> );\
> static const post = PermissionDef(\
> 'fleet.waybill.post',\
> title: 'Проведение списания ГСМ в регистры и ГК РСБУ',\
> defaultRoles: \[.chiefAccountant, .primaryAccountant\],\
> );\
> }\
> \
> // 4. Справочник «Спецтехника» (CatalogDef\<T\>) с историей норм расхода ГСМ\
> final specialEquipmentCatalog = CatalogDef\<Vehicle\>(\
> key: 'special_equipment',\
> title: 'Спецтехника',\
> temporalMode: .effectiveDated,\
> codePolicy: const CodePolicy(prefix: 'ТЕХ-', length: 5),\
> permissions: const CrudPerms(read: FleetPerms.read, write: FleetPerms.edit),\
> fields: (f) =\> (\
> plateNumber: f.text('plate_number', label: 'Гос. номер', maxLength: 20, required: true, indexed: true),\
> baseNormPer100Km: f.qty('base_norm_per_100km', label: 'Норма ГСМ (л/100 км)', scale: 3, required: true),\
> fuelItemId: f.ref('fuel_item_id', target: CoreCatalogs.items, label: 'Номенклатура ГСМ (10.03)', required: true),\
> costCenterId: f.ref('cost_center_id', target: CoreCatalogs.costCenters, label: 'Подразделение затрат (20)', required: true),\
> ),\
> hydrate: (row, f) =\> Vehicle(\
> VehicleId(row.id),\
> row.code,\
> row.name,\
> row.get(f.plateNumber),\
> row.get(f.baseNormPer100Km),\
> row.get(f.fuelItemId),\
> row.get(f.costCenterId),\
> ),\
> );\
> \
> // 5. Регистр накопления остатков ГСМ в баках спецтехники\
> final fuelBalanceRegister = AccumulationRegisterDef.balances(\
> key: 'fuel_balances',\
> title: 'Остатки ГСМ в баках техники',\
> checkpointGrain: .month,\
> dimensions: (d) =\> (\
> vehicleId: d.ref('vehicle_id', target: specialEquipmentCatalog),\
> fuelItemId: d.ref('fuel_item_id', target: CoreCatalogs.items),\
> ),\
> resources: (r) =\> (\
> liters: r.qty('liters', scale: 3),\
> costAmount: r.money('cost_amount'),\
> ),\
> );\
> \
> // 6. Первичный документ «Путевой лист» (DocumentDef\<TDoc, TLine\>) с Typst и проводками 20 / 10.03\
> final waybillDocument = DocumentDef\<Waybill, WaybillRouteLine\>(\
> key: 'waybill',\
> title: 'Путевой лист',\
> numerator: const NumeratorSpec(prefix: 'ПЛ-', periodicity: .year, length: 7),\
> permissions: const DocPerms(read: FleetPerms.read, write: FleetPerms.edit, post: FleetPerms.post),\
> header: (f) =\> (\
> vehicleId: f.ref('vehicle_id', target: specialEquipmentCatalog, label: 'Спецтехника', required: true, indexed: true),\
> driverId: f.ref('driver_id', target: CoreCatalogs.employees, label: 'Водитель', required: true),\
> isWinterSeason: f.boolean('is_winter_season', label: 'Зимний режим', defaultValue: false),\
> winterSurchargePct: f.decimal('winter_surcharge_pct', label: 'Зимняя надбавка, %', scale: 2, defaultValue: .zero),\
> ),\
> lineTableKey: 'routes',\
> lineTableTitle: 'Маршруты и расход ГСМ',\
> lineFields: (lf) =\> (\
> routeName: lf.text('route_name', label: 'Маршрут следования', maxLength: 200, required: true),\
> distanceKm: lf.qty('distance_km', label: 'Пробег, км', scale: 2, required: true),\
> actualLiters: lf.qty('actual_liters', label: 'Факт расхода, л', scale: 3, required: true),\
> ),\
> hydrateLine: (row, lf) =\> WaybillRouteLine(\
> row.lineNo,\
> row.get(lf.routeName),\
> row.get(lf.distanceKm),\
> row.get(lf.actualLiters),\
> ),\
> hydrateDoc: (doc, h, lines) =\> Waybill(\
> WaybillId(doc.id),\
> doc.docNumber,\
> doc.businessDate,\
> doc.status,\
> VehicleId(doc.get(h.vehicleId).value),\
> doc.get(h.driverId),\
> doc.get(h.isWinterSeason),\
> doc.get(h.winterSurchargePct),\
> lines,\
> ),\
> printTemplates: \[\
> TypstTemplateDef\<Waybill\>(\
> hookSlug: 'waybill_es_4p',\
> title: 'Путевой лист грузового автомобиля (Форма № 4-П)',\
> assetPath: 'assets/typst/waybill_4p.typ',\
> resolvePayload: (doc, ctx) async =\> {\
> 'docNumber': doc.docNumber,\
> 'date': doc.businessDate.toIso8601(),\
> 'vehicle': await ctx.lookupDisplay(specialEquipmentCatalog, doc.vehicleId, asOf: doc.businessDate),\
> 'driver': await ctx.lookupDisplay(CoreCatalogs.employees, doc.driverId, asOf: doc.businessDate),\
> 'totalKm': doc.lines.fold(Quantity.zero(2), (s, r) =\> s + r.distanceKm).toJson(),\
> 'totalLiters': doc.lines.fold(Quantity.zero(3), (s, r) =\> s + r.actualLiters).toJson(),\
> 'routes': \[\
> for (final r in doc.lines)\
> {'no': r.lineNo, 'name': r.routeName, 'km': r.distanceKm.toJson(), 'liters': r.actualLiters.toJson()},\
> \],\
> },\
> ),\
> \],\
> posting: PostingContributor\<Waybill\>(\
> prefetch: (doc, pre) =\> pre\
> ..catalogAsOf(specialEquipmentCatalog, doc.vehicleId, at: doc.businessDate)\
> ..registerBalanceAt(fuelBalanceRegister, at: doc.businessDate, where: (d) =\> d.vehicleId.eq(doc.vehicleId)),\
> contribute: (doc, ctx, batch) {\
> if (doc.lines.isEmpty) {\
> return .err(const PostingError('EMPTY_ROUTES', 'Заполните хотя бы одну строку маршрута'));\
> }\
> final vehicle = ctx.prefetched(specialEquipmentCatalog, doc.vehicleId);\
> final tankBal = ctx.prefetchedBalance(fuelBalanceRegister, (\
> vehicleId: doc.vehicleId,\
> fuelItemId: vehicle.fuelItemId,\
> ));\
> \
> final burnedLiters = doc.lines.fold(Quantity.zero(3), (s, r) =\> s + r.actualLiters);\
> if (burnedLiters \> tankBal.liters) {\
> return .err(PostingError(\
> 'FUEL_SHORTAGE',\
> 'Недостаточно топлива в баке \${vehicle.plateNumber}: остаток \${tankBal.liters}, расход \$burnedLiters',\
> ));\
> }\
> \
> final writeOffCost = tankBal.costAmount.allocateProportionally(\
> numerator: burnedLiters,\
> denominator: tankBal.liters,\
> );\
> \
> // Движение расхода в регистр накопления остатков ГСМ\
> batch.moveRegister(\
> fuelBalanceRegister,\
> direction: .expense,\
> dimensions: (vehicleId: doc.vehicleId, fuelItemId: vehicle.fuelItemId),\
> resources: (liters: burnedLiters, costAmount: writeOffCost),\
> );\
> \
> // Проводка в Главную книгу РСБУ: Дт 20.01 — Кт 10.03\
> batch.postGlEntry(\
> debitAccount: RsbuAccounts.a20_01,\
> debitSubkonto: GlSubkonto(costCenterId: vehicle.costCenterId),\
> creditAccount: RsbuAccounts.a10_03,\
> creditSubkonto: GlSubkonto(itemId: vehicle.fuelItemId, extEntityId: vehicle.id.value),\
> amount: writeOffCost,\
> memo: 'Списание ГСМ по путевому листу \${doc.docNumber} (\${vehicle.plateNumber})',\
> );\
> \
> return .ok(null);\
> },\
> ),\
> );\
> \
> // 7. Действие со шторкой (ActionBuilder -\> автоматически порождает CommandSpec + MCP ToolDescriptor!)\
> final importGlonassAction = ActionBuilder.forDocument(waybillDocument, key: 'import_glonass_tracks')\
> .label('Заполнить по ГЛОНАСС')\
> .icon(.satelliteAlt)\
> .intent(.secondary)\
> .authorize(FleetPerms.edit, denialTooltip: 'Нет прав на редактирование путевых листов')\
> .slideOver(\
> heading: 'Импорт телеметрии смены',\
> schema: (s) =\> (\
> shiftStart: s.dateTime('shift_start', label: 'Начало смены', required: true),\
> shiftEnd: s.dateTime('shift_end', label: 'Конец смены', required: true),\
> ),\
> )\
> .execute((doc, input, ctx) async {\
> final tracks = await ctx.integrationPort('glonass_telematics').fetchTracks(\
> vehicleId: doc.vehicleId.value,\
> from: input.shiftStart,\
> to: input.shiftEnd,\
> );\
> return .ok(doc.withReplacedLines(tracks.toRouteLines()));\
> });\
> \
> // 8. Рабочая страница списка и карточки (PageDef + TableBuilder + FormBuilder -\> AXF v1)\
> final waybillWorkspacePage = PageDef.detailSplit(\
> key: 'waybills_workspace',\
> title: 'Путевые листы и ГСМ',\
> source: waybillDocument,\
> authorize: FleetPerms.read,\
> kpiCards: \[\
> KpiCardDef.fromQuery(\
> label: 'Топливо в баках, л',\
> query: () =\> fuelBalanceRegister.balances(at: .today(), dimensions: (d) =\> \[\]).sum((r) =\> r.liters),\
> ),\
> \],\
> table: (TableBuilder\<Waybill\> tb, h) =\> tb\
> ..defaultSort(tb.businessDate, .desc)\
> ..columns(\[\
> tb.docNumberCol(),\
> tb.businessDateCol(),\
> tb.statusBadgeCol(),\
> tb.refCol(h.vehicleId),\
> tb.refCol(h.driverId),\
> \])\
> ..filters(\[h.vehicleId, h.driverId, tb.statusFilter\]),\
> form: (FormBuilder\<Waybill\> fb, h, lf) =\> fb\
> ..headerActions(\[fb.postOrReverseAction(), fb.printAction('waybill_es_4p'), importGlonassAction\])\
> ..sections(\[\
> fb.section('Шапка путевого листа', columns: 2, children: \[\
> fb.field(h.vehicleId),\
> fb.field(h.driverId),\
> fb.field(h.isWinterSeason),\
> // Клиентское реактивное AST-правило без серверного round-trip!\
> fb.field(h.winterSurchargePct).visibleWhen(fb.rx(h.isWinterSeason).isTrue),\
> \]),\
> fb.lineGrid(\
> title: 'Маршруты следования',\
> columns: \[fb.lineCol(lf.routeName), fb.lineCol(lf.distanceKm), fb.lineCol(lf.actualLiters)\],\
> totals: \[fb.sumTotal(lf.distanceKm), fb.sumTotal(lf.actualLiters)\],\
> ),\
> \]),\
> );\
> \
> // 9. Аналитический отчёт расхода топлива (на регистровом Fluent Query DSL)\
> final fuelVarianceReport = SemanticReportDef(\
> key: 'fuel_norm_variance_report',\
> title: 'Ведомость оборотов и расхода ГСМ по технике',\
> authorize: FleetPerms.read,\
> parameters: (p) =\> (period: p.dateRange('period', label: 'Период', defaultValue: .currentMonth)),\
> buildQuery: (params) =\> fuelBalanceRegister\
> .turnovers(period: params.period, grain: .month, dimensions: (d) =\> \[d.vehicleId, d.fuelItemId\])\
> .joinOne(\
> specialEquipmentCatalog.asOf(params.period.end),\
> on: (turn, veh) =\> turn.vehicleId.eq(veh.id),\
> )\
> .select((turn, veh) =\> (\
> month: turn.periodBucket,\
> plateNumber: veh.plateNumber,\
> fuelItem: turn.fuelItemId,\
> openingLiters: turn.opening.liters,\
> receivedLiters: turn.receipt.liters,\
> burnedLiters: turn.expense.liters,\
> closingLiters: turn.closing.liters,\
> burnedCost: turn.expense.costAmount,\
> )),\
> );\
> \
> // 10. Сборка модуля через AxiomaModuleBuilder (единый источник истины — 0 ручного YAML!)\
> final fleetManagementModule = AxiomaModuleBuilder(\
> key: 'plg_fleet',\
> version: '1.2.0',\
> title: 'Управление спецтехникой и ГСМ',\
> )\
> ..permissions(\[FleetPerms.read, FleetPerms.edit, FleetPerms.post\])\
> ..catalog(specialEquipmentCatalog)\
> ..register(fuelBalanceRegister)\
> ..document(waybillDocument)\
> ..page(waybillWorkspacePage, navSection: CoreNavSection.operations, priority: 40)\
> ..report(fuelVarianceReport, navSection: CoreNavSection.analytics);

## 4. Типизированный Fluent Query & Register DSL (Полная замена языка запросов 1С и защита от full-scan/fan-out)

Пакет **packages/erp-sdk/contracts/axioma_query_dsl** и его компилятор в **axioma_data** (\[UPSTREAM PR IN ERP-SDK\], надстраиваемый над существующим контрактом SemanticQuery {describe, validate, run} — \[EXISTING SDK\]) полностью заменяют текстовый язык запросов 1С типизированным графовым AST в духе **Malloy + Drizzle ORM**<sup>89</sup>.

### 4.1. Спецификация классов и нативных учётных операторов Fluent Query DSL

Ниже приведены ключевые контракты публичного API axioma_query_dsl:

> Dart
>
> // package:axioma_query_dsl/axioma_query_dsl.dart \[UPSTREAM PR IN ERP-SDK\]\
> \
> /// 1. Нативные регистровые срезы (замена виртуальных таблиц 1С Остатки / Обороты / ОстаткиИОбороты)\
> extension AccumulationRegisterQueryExt\<TDims extends Record, TRes extends Record\>\
> on AccumulationRegisterDef\<TDims, TRes\> {\
> /// Виртуальный срез остатков на дату (Checkpoint YYYY-MM-01 + Delta Movements)\
> RegisterBalanceQuery\<TDims, TRes\> balances({\
> required BusinessDate at,\
> required List\<DimCol\> Function(TDims d) dimensions,\
> Expr\<bool\> Function(TDims d)? filter,\
> });\
> \
> /// Виртуальный срез начального/конечного сальдо и оборотов за период с шагом (Day / Month / Recorder)\
> RegisterTurnoverQuery\<TDims, TRes\> turnovers({\
> required DateRange period,\
> TurnoverGrain grain = .summary,\
> required List\<DimCol\> Function(TDims d) dimensions,\
> Expr\<bool\> Function(TDims d)? filter,\
> });\
> }\
> \
> /// 2. Оборотно-сальдовая ведомость и анализ субконто Главной книги (РСБУ / УУ)\
> abstract final class GlRegister {\
> static GlTrialBalanceQuery trialBalance({\
> required DateRange period,\
> AccountFilter? accounts,\
> List\<SubkontoKey\> subkonto = const \[\],\
> Expr\<bool\> Function(GlFilterScope gl)? filter,\
> });\
> }\
> \
> /// 3. Битемпоральный срез справочников и норм (замена СрезПоследних без его архитектурных дыр!)\
> extension BitemporalCatalogQueryExt\<TEntity, TCols\> on CatalogDef\<TEntity\> {\
> /// Фильтрует полуинтервалы \[valid*\_from, valid\_*to) × \[tx*\_from, tx\_*to):\
> /// - для фиксированной даты среза отчёта: .asOf(reportDate, knowledgeAt: auditTimestamp)\
> /// - для даты каждой строки документа в JOIN: .asOfEach((doc) =\> doc.businessDate)\
> QueryableSource\<TEntity, TCols\> asOf(BusinessDate validDate, {Instant? knowledgeAt});\
> CorrelatedTemporalSource\<TEntity, TCols, TLeft\> asOfEach\<TLeft\>(\
> Expr\<BusinessDate\> Function(TLeft leftRow) validDateSelector, {\
> Instant? knowledgeAt,\
> });\
> }\
> \
> /// 4. Графовый конструктор выборок с защитой зерна (Grain-Safe Query Builder)\
> abstract interface class SourceQuery\<TCols, TRootGrain\> {\
> SourceQuery\<TCols, TRootGrain\> where(Expr\<bool\> Function(TCols row) predicate);\
> \
> /// Соединение N:1 / 1:1 к первичному ключу справочника или шапки (зерно TRootGrain неизменно!)\
> JoinedOneQuery\<TCols, TRightCols, TRootGrain\> joinOne\<TRight, TRightCols\>(\
> QueryableSource\<TRight, TRightCols\> right, {\
> required Expr\<bool\> Function(TCols l, TRightCols r) on,\
> });\
> \
> /// Присоединение дочерней ТЧ 1:N с обязательной локальной агрегацией ветви (Malloy Aggregate Locality):\
> /// физически компилируется в предагрегированный CTE по PK шапки, исключая fan-out и chasm trap!\
> GrainProtectedQuery\<TCols, TRootGrain\> withChildAggregates\<TLineCols, TBranchMeasures extends Record\>(\
> ChildLineSource\<TRootGrain, TLineCols\> lineCollection, {\
> Expr\<bool\> Function(TLineCols line)? filter,\
> required TBranchMeasures Function(BranchAggScope\<TLineCols\> agg, TLineCols line) measures,\
> });\
> \
> GroupedQuery\<TKeys, TOutMeasures\> groupBy\<TKeys extends Record, TOutMeasures extends Record\>({\
> required TKeys Function(TCols row) keys,\
> required TOutMeasures Function(RootAggScope\<TRootGrain\> agg, TCols row) measures,\
> });\
> }

### 4.2. Правила безопасной компиляции AST в SQL внутри axioma_data

Компилятор AxiomaQueryCompiler внутри axioma_data транслирует AST в параметризованный SQL для PostgreSQL 19 и SQLite 3.46+ с соблюдением четырёх жёстких инвариантов:

1.  **Автоматическое подавление Fan-Out и Chasm Trap через CTE Pre-Aggregation.** При соединении шапки документа (например, doc_sales_invoice со стоимостью доставки 500.00 ₽ в шапке) одновременно с тремя строками ТЧ Товары (6 000.00 ₽) и двумя строками ТЧ Услуги (1 000.00 ₽) наивный SQL с двумя LEFT JOIN порождает декартово произведение 3 × 2 = 6 промежуточных строк, раздувая доставку в 6 раз (3 000.00 ₽), товары в 2 раза (12 000.00 ₽), а услуги в 3 раза (3 000.00 ₽) без единого предупреждения СУБД<sup>7</sup>. В AxiomaQueryCompiler каждый узел withChildAggregates изолируется в отдельное обобщённое табличное выражение WITH \_\_agg\_\<branch\> AS (SELECT org_id, doc_id, SUM(...) ... GROUP BY org_id, doc_id) до выполнения LEFT JOIN с шапкой<sup>6</sup>. Кардинальность соединения остаётся строго линейной (1:1), суммы совпадают до копейки, а в производственных сценариях на PostgreSQL раннее сворачивание CTE снижает время выполнения с 20 с до 450 мс и устраняет сброс сортировки во временные файлы на диске<sup>6</sup>.

2.  **Расчёт остатков и оборотов через Checkpoint + Delta без горячих блокировок.** Вместо синхронно блокируемой таблицы текущих итогов 1С<sup>99</sup> регистр хранит append-only таблицу движений reg\_\<key\>\_movements и помесячные чекпоинты reg\_\<key\>\_checkpoints на YYYY-MM-01<sup>7</sup>. Вызов register.balances(at: date, ...) разворачивается компилятором в UNION ALL закрытого чекпоинта начала месяца date.startOfMonth и движений mv.direction \* mv.resource за короткий полуинтервал \[startOfMonth, date\] с фильтрацией нулевых остатков HAVING SUM(...) \<\> 0<sup>7</sup>.

3.  **Двойной контур изоляции данных (AST Mandatory Rewrite + PG 19 FORCE RLS).** Сторонние разработчики не имеют прямого доступа к драйверу БД; более того, отраслевая практика мультитенантных SaaS на PostgreSQL подчёркивает, что полагаться только на RLS без фильтрации в слое доступа к данным рискованно, поэтому RLS должен выступать вторым эшелоном защиты поверх обязательной аппликативной врезки с индексом по ведущему ключу тенанта<sup>81</sup>. В axioma_data проход MandatorySecurityRewriter автоматически внедряет org_id = :\_\_ctx_org_id AND is_sandbox = :\_\_ctx_sandbox и предикаты PDP (is_sensitive = 0 OR :\_\_pdp_read_sensitive = 1) в каждый базовый FROM и каждый внутренний CTE (обеспечивая идентичную защиту на SQLite и PostgreSQL<sup>7</sup>). Одновременно в PostgreSQL 19 на всех таблицах активированы ENABLE ROW LEVEL SECURITY и FORCE ROW LEVEL SECURITY с политиками AS RESTRICTIVE, вызывающими STABLE-функции контекста в некоррелированном подзапросе (SELECT axioma_sec.current_org_id()) для однократного вычисления через InitPlan (loops = 1, ускорение свыше 1 000x на выборках в 10 000 строк относительно построчного вызова функции<sup>8</sup>).

4.  **Статический анализатор индексов QueryCostGuard.** На этапе валидации (SemanticQuery.validate и в axioma_dev_mcp) анализатор сопоставляет предикаты фильтрации и группировки со схемой индексов таблицы (где org_id всегда идёт первой колонкой<sup>81</sup>). Любой запрос плагина к регистру движений или журналу проводок без ограничения по индексированному измерению или с неограниченным диапазоном дат отклоняется с кодом ERR_QUERY_MISSING_INDEX по аналогии с бюджетом стоимости запроса MAX_COST_EXCEEDED в Shopify<sup>62</sup>.

### 4.3. Таблица трансляции: Запрос 1С с ВТ → Fluent SDK AiFina → Безопасный SQL

Сравним реализацию типовой учётной выборки: *«Получить выручку по проведённым реализациям за период в разрезе Контрагента и Тарифа его договора (действовавшего на дату документа!), сложив доставку из шапки, сумму ТЧ Товары и сумму ТЧ Услуги без удвоения»*.

| **Уровень представления** | **Код запроса и архитектурные свойства** |
|----|----|
| **1С:Предприятие 8.3 / 1С:Элемент (~34 строки текста, 3 ручные ВТ)**<sup>2</sup> | Четыре пакетных строковых запроса с ручным ПОМЕСТИТЬ ВТ_Тарифы ИНДЕКСИРОВАТЬ ПО Договор, ПОМЕСТИТЬ ВТ_Товары ИНДЕКСИРОВАТЬ ПО Ссылка, ПОМЕСТИТЬ ВТ_Услуги ИНДЕКСИРОВАТЬ ПО Ссылка и финальным ЛЕВОЕ СОЕДИНЕНИЕ. Опечатки в именах полей не ловятся компилятором, СрезПоследних(&КонецПериода) ошибочно берёт один срез вместо даты каждой реализации и не закрывает истёкшие тарифы<sup>7</sup>, а пропуск ИНДЕКСИРОВАТЬ ПО вызывает полный скан временных таблиц. |
| **AiFina 2.0 Fluent Query DSL (8 строк выражения в SDK)** | Строгая проверка типов на этапе компиляции, автокомплит всех полей в IDE, честный коррелированный asOfEach на дату каждого документа и автоматическая защита зерна двух ТЧ без ручных временных таблиц. |
| **Сгенерированный axioma_data SQL (PG 19 / SQLite 3.46+)** | Автоматические CTE \_\_agg_goods и \_\_agg_services до соединения (0 удвоения сумм<sup>7</sup>), полуинтервальный битемпоральный join \[valid_from, valid_to) × \[tx_from, tx_to)<sup>7</sup> и гарантированная врезка :\_\_ctx_org_id, :\_\_ctx_sandbox и :\_\_pdp_read_sensitive. |

Код в axioma_query_dsl:

> Dart
>
> final revenueByCustomerAndTariff = Query.from(CoreDocs.salesInvoice)\
> .where((inv) =\> inv.status.eq(.posted) & inv.businessDate.between(period.start, period.end))\
> .joinOne(CoreCatalogs.contractTerms.asOfEach((inv) =\> inv.businessDate), on: (inv, t) =\> inv.contractId.eq(t.contractId))\
> .withChildAggregates(CoreDocs.salesInvoice.goodsLines, measures: (agg, l) =\> (goods: agg.sum(l.amount)))\
> .withChildAggregates(CoreDocs.salesInvoice.serviceLines, measures: (agg, l) =\> (services: agg.sum(l.amount)))\
> .groupBy(\
> keys: (r) =\> (customerId: r.left.customerId, tariff: r.right.tariffTier),\
> measures: (agg, r) =\> (delivery: agg.sum(r.left.deliveryFee), goods: agg.sumBranch(r.b1.goods), services: agg.sumBranch(r.b2.services)),\
> );

Сгенерированный компилятором axioma_data параметризованный SQL (единый для PostgreSQL 19 и SQLite 3.46+):

> SQL
>
> WITH "\_\_agg_goods" AS (\
> SELECT g."org_id", g."doc_id", SUM(g."amount_minor") AS "goods_minor"\
> FROM "doc_sales_invoice_goods" g\
> WHERE g."org_id" = :\_\_ctx_org_id AND g."is_sandbox" = :\_\_ctx_sandbox\
> GROUP BY g."org_id", g."doc_id"\
> ),\
> "\_\_agg_services" AS (\
> SELECT s."org_id", s."doc_id", SUM(s."amount_minor") AS "services_minor"\
> FROM "doc_sales_invoice_services" s\
> WHERE s."org_id" = :\_\_ctx_org_id AND s."is_sandbox" = :\_\_ctx_sandbox\
> GROUP BY s."org_id", s."doc_id"\
> )\
> SELECT\
> h."customer_id" AS "customerId",\
> ct."tariff_tier" AS "tariff",\
> SUM(h."delivery_fee_minor") AS "delivery",\
> SUM(COALESCE(ag."goods_minor", 0)) AS "goods",\
> SUM(COALESCE(asv."services_minor", 0)) AS "services"\
> FROM "doc_sales_invoice" h\
> LEFT JOIN "cat_contract_terms_temporal" ct\
> ON ct."org_id" = h."org_id"\
> AND ct."contract_id" = h."contract_id"\
> AND ct."valid_from" \<= h."business_date" AND h."business_date" \< ct."valid_to"\
> AND ct."tx_from" \<= :\_\_ctx_knowledge_at AND :\_\_ctx_knowledge_at \< ct."tx_to"\
> LEFT JOIN "\_\_agg_goods" ag\
> ON ag."org_id" = h."org_id" AND ag."doc_id" = h."id"\
> LEFT JOIN "\_\_agg_services" asv\
> ON asv."org_id" = h."org_id" AND asv."doc_id" = h."id"\
> WHERE h."org_id" = :\_\_ctx_org_id\
> AND h."is_sandbox" = :\_\_ctx_sandbox\
> AND (h."is_sensitive" = 0 OR :\_\_pdp_read_sensitive = 1)\
> AND h."status" = 'posted'\
> AND h."business_date" BETWEEN :p_start AND :p_end\
> GROUP BY h."customer_id", ct."tariff_tier";

## 5. Архитектура In-App конструктора AiFina Studio (Zero-DDL vs plg\_\*, Песочница, Версионность и AI Vibe-Builder)

Встроенный в платформу конструктор **AiFina Studio** (\[NEW STUDIO MODULE\]) даёт аналитику, бухгалтеру-внедренцу и владельцу бизнеса UX уровня **Airtable Interface Designer**<sup>84</sup> в сочетании с AI-ассистентом уровня **Agentforce Vibes**<sup>47</sup>, сохраняя 100% совместимость с AxiomaIR, AXF v1, SemanticQuery и MCP.

### 5.1. Два класса хранения сущностей и онлайн-миграция Promote to Module

Чтобы добавление клиентом десятков справочников и документов в разгар рабочего дня никогда не вызывало очередей блокировок ALTER TABLE на мультитенантном кластере PostgreSQL<sup>10</sup>, хранение разделено на два взаимодополняющих уровня:

1.  **Уровень 1 — Runtime-кастомизация тенанта (Zero-DDL, таблицы ext_field_def и cst\_\* в axioma_data):** доработка системных документов выполняется через существующий механизм JSON-колонки ext + реестр ext_field_def (\[EXISTING SDK\]), а новые пользовательские справочники, первичные документы и регистры сразу после нажатия «Опубликовать» работают поверх предсозданных типизированных таблиц cst_entity_defs, cst_records, cst_lines, cst_ref_edges и cst_reg_movements (\[UPSTREAM PR IN ERP-SDK\]). Ключевые поисковые и учётные поля (org_id, entity_key, id, is_sandbox, code, doc_number, business_date, status, is_sensitive, битемпоральные метки, amount_minor, qty_scaled) хранятся в нативных колонках с готовыми B-tree индексами (избегая оверхеда TOAST на небольших JSONB-документах<sup>114</sup>), а пользовательские реквизиты — в data_json. На PostgreSQL 19 фильтрация по кастомным полям с первой миллисекунды обслуживается индексом GIN (data_json jsonb_path_ops), пока фоновый воркер StudioIndexManager асинхронно строит адресные частичные B-tree индексы выражений CREATE INDEX CONCURRENTLY с SET lock_timeout = '2s'<sup>10</sup>. На локальном SQLite функциональные индексы json_extract(data_json, '\$.field') создаются мгновенно<sup>7</sup>.

2.  **Уровень 2 — Промышленные модули партнёров и RegHub (plg\_\<key\>\_\*):** крупные тиражные решения используют выделенные физические таблицы Drift plg\_\<key\>\_\* с нативными колонками и контролируемыми forward-only миграциями.

**Плавный переход «Promote to Module» (axioma studio promote \<pkg\>):** когда созданная клиентом в AiFina Studio подсистема на cst\_\* перерастает в коммерческий модуль для маркетплейса RegHub или превышает порог в миллионы записей, сервис PromoteToModuleService (\[NEW STUDIO MODULE\]) автоматически конвертирует AxiomaIrBundle в готовый Git-репозиторий на axioma_dev_sdk 2.0 со всеми таблицами plg\_\<key\>\_\* и сохранением ir_keys.json. Для переноса накопленных данных исходного тенанта выполняется бесшовный трёхфазный переход **Expand → Batch Backfill → Cutover**: создаются таблицы plg\_\<key\>\_\*, в CommandBus включается двойная запись, фоновая джоба батчами по 1 000 строк копирует записи из cst_records / cst_lines в plg\_\<key\>\_\* с сохранением первичных UUID<sup>19</sup>, после чего studio_packages.storage_tier атомарно переключается на plugin_physical без остановки работы пользователей и без поломки внешних ссылок.

### 5.2. Жизненный цикл доработки: Overlay Sandbox, 4 Гейта и Rollback в 1 клик

Ни одна правка в AiFina Studio не применяется напрямую к боевому контуру учёта. Весь цикл проходит через изолированную песочницу и неизменяемый журнал версий studio_revisions:

> Фрагмент кода
>
> sequenceDiagram\
> actor User as Аналитик_или_Владелец\
> participant Vibe as StudioVibeAgent\
> participant Draft as studio_revisions\
> participant Gates as PublishGatekeeper\
> participant Sandbox as OverlaySandbox\
> participant Prod as RuntimeHost\
> \
> User-\>\>Vibe: Запрос на учёт выдачи спецодежды со сроком 12 мес и напоминанием\
> Vibe-\>\>Vibe: Интроспекция схемы тенанта и лимитов AXF\
> Vibe--\>\>User: Карточка Plan со списком сущностей, счетов 10.10/10.11 и экрана\
> User-\>\>Vibe: Подтверждение сборки черновика (Act)\
> Vibe-\>\>Draft: Запись валидного AxiomaIrBundle со статусом draft vN\
> Draft-\>\>Gates: Прогон AXF Budget + Ref Lock + GL Balance + QueryCostGuard\
> Gates--\>\>Draft: Статус validated + отчёт бюджета AXF\
> Draft-\>\>Sandbox: Монтирование ревизии vN + демо-данные с флагом is_sandbox = 1\
> Sandbox--\>\>User: Живое превью формы, проведения и PDF МБ-7 без записи в боевую ГК\
> User-\>\>Prod: Команда Publish vN\
> Prod-\>\>Prod: Атомарный UPDATE active_version = N и сброс кэша метаданных за 10 мс\
> User-\>\>Prod: При необходимости отката 1 клик Rollback возвращает active_version = N - 1

В режиме **Overlay Sandbox (is_sandbox = 1)** конструктор позволяет открывать формы, выбирать реальных сотрудников и номенклатуру организации (в режиме read-only) и нажимать кнопку «Провести»: все создаваемые документы и движения регистров изолируются колонкой is_sandbox = 1, а предпросмотр бухгалтерских проводок формируется в памяти / песочном буфере без единой записи в боевой журнал проводок Главной книги. Перед активацией ревизии PublishGatekeeper проверяет соблюдение бюджета AXF (D37–D39), отсутствие удаления заблокированных историческими проводками ссылок (cst_ref_edges), баланс дебета и кредита шаблонного проведения и индексируемость выборок. Публикация и откат сводятся к атомарному переключению указателя studio_packages.active_version (по принципу Release Manager в Retool<sup>41</sup>).

### 5.3. Пошаговая работа AI Vibe-Builder на кейсе учёта спецодежды

На запрос пользователя в чате AiFina Studio: *«Сделай учёт выдачи спецодежды сотрудникам со сроком носки 12 месяцев и напоминанием о списании»* встроенный **StudioVibeAgent** (\[NEW STUDIO MODULE\]) исполняет детерминированный конвейер синтеза AxiomaIR:

1.  **Интроспекция контекста тенанта (Introspect):** агент считывает существующие справочники ядра (core.employee, core.item, core.department), план счетов РСБУ тенанта (субсчета 10.10 «Спецоснастка и спецодежда на складе» и 10.11 «Спецоснастка и спецодежда в эксплуатации») и текущую заполненность разделов навигации AXF<sup>47</sup>.

2.  **Согласование плана (Plan Mode):** до генерации артефактов агент представляет пользователю структурный план из пяти связанных узлов: справочника Нормы выдачи спецодежды (cst_ppe_norm с дефолтным wear_months = 12), первичного документа Выдача спецодежды (cst_ppe_issue с табличной частью items, автоподстановкой срока носки из нормы по принципу fetch_from<sup>71</sup> и вычисляемой датой списания wear_end_date = addMonths(business_date, wear_months)), регистра накопления остатков Спецодежда в эксплуатации у сотрудников (cst_reg_ppe_in_use), печатной ведомости МБ-7 на Typst<sup>113</sup> и ежедневного сценария напоминания AgenTools<sup>54</sup>.

3.  **Синтез под грамматическим ограничением (Constrained Act Mode):** после одобрения плана LLM генерирует не произвольный код, а строго типизированный JSON-пакет по схеме AxiomaIR v2.0 (structured outputs), где: проводка привязана к декларативному шаблону Дт 10.11 Кт 10.10; экран detail-split встроен в существующий раздел меню Склад и ТМЦ (плюс вкладка \#plugin_tabs в карточке core.employee); сценарий scn_ppe_writeoff_reminder использует регистровый запрос cst_reg_ppe_in_use.balances(...) с фильтром wear_end_date \<= today() + 14d и durable-шаг waitForApproval для подтверждения бухгалтером создания документа списания<sup>35</sup>.

4.  **Интерактивная верификация в песочнице:** система автоматически создаёт 3 тестовые выдачи (is_sandbox = 1), рендерит живую форму AXF v1, показывает сформированные проводки 10.11 / 10.10 и скомпилированный PDF-лист МБ-7, запрашивая явное нажатие кнопки **«Опубликовать v1»**<sup>54</sup>.

## 6. Инструментарий внешнего разработчика (axioma_dev_mcp для IDE, CLI, Hot-Reload и тестирование)

Для внешних команд и интеграторов, разрабатывающих коммерческие модули в VS Code, Cursor, Antigravity или Claude Code, поставляются пакеты **axioma_dev_mcp** и **axioma_cli 2.0** (\[UPSTREAM PR IN ERP-SDK\]).

### 6.1. Локальный MCP-сервер разработчика axioma_dev_mcp

Практика эксплуатации агентских IDE показывает, что одновременное подключение более ~20 MCP-инструментов перегружает контекст выбора модели и снижает точность планирования<sup>46</sup>. Поэтому axioma_dev_mcp (совместимый со спецификацией MCP 2026-07-28<sup>21</sup>) предоставляет компактный, ортогональный набор из **4 ресурсов** и **10 инструментов**, объединяющий лучшие решения **Laravel Boost**<sup>22</sup>, **Shopify AI Toolkit**<sup>62</sup> и **ServiceNow SDK**<sup>23</sup>:

| **Категория** | **Идентификатор в axioma_dev_mcp** | **Точная функция и механизм предотвращения галлюцинаций LLM** |
|----|----|----|
| **Resource** | axioma://sdk/docs/{topic} | Отдаёт документацию и примеры axioma_dev_sdk, извлечённые **непосредственно из установленной в pubspec.lock версии пакета** (0 рассинхрона с версией SDK<sup>22</sup>). |
| **Resource** | axioma://core/catalog-and-slots | Схема всех доступных для ссылок сущностей ядра, субсчетов RsbuAccounts, событий и типизированных UI-слотов (#plugin_tabs, \#ext_fields, header.actions). |
| **Resource** | axioma://workspace/ir-snapshot | Живой скомпилированный AxiomaIrBundle + карта ir_keys.json текущего пакета. |
| **Resource** | axioma://playground/last-error | Последнее исключение, отказ PDP, ошибка баланса проводки или лог из запущенного DevPlayground<sup>22</sup>. |
| **Tool 1** | list_core_entities | Поиск системных и подключённых справочников/документов/регистров с точными Dart-типами EntityId и полями<sup>22</sup>. |
| **Tool 2** | inspect_extension_slots | Проверяет разрешённые слоты конкретного системного экрана и возвращает свободный остаток его 2D-бюджета композиции AXF. |
| **Tool 3** | scaffold_catalog | Создаёт файл CatalogDef\<T\> на Dart 3.13, страницу списка/карточки и регистрирует стабильные UUID в ir_keys.json. |
| **Tool 4** | scaffold_document | Создаёт DocumentDef с ТЧ, шаблоном PostingContributor, заготовкой печатной формы .typ и unit-тестом проведения. |
| **Tool 5** | validate_axf_budget | Компилирует все экраны и слоты модуля в AXF v1 и проверяет соблюдение контракта D37–D39 до запуска приложения<sup>62</sup>. |
| **Tool 6** | explain_query_plan | Транслирует запрос axioma_query_dsl в SQL (PG 19 + SQLite), запускает QueryCostGuard, проверяет отсутствие fan-out и возвращает EXPLAIN QUERY PLAN<sup>22</sup>. |
| **Tool 7** | preview_typst_print | Компилирует .typ макет с тестовым JSON-контекстом, возвращая точные строки синтаксических ошибок и предупреждения вёрстки страниц<sup>115</sup>. |
| **Tool 8** | sync_studio_ir | Запускает StudioAstPatcher для двустороннего обмена (pull / push --dry-run) с песочницей AiFina Studio<sup>34</sup>. |
| **Tool 9** | run_contract_tests | Исполняет контрактный и учётный тест-сьют модуля на in-memory SQLite за \< 500 мс с выдачей структурированного JSON-результата. |
| **Tool 10** | verify_release_compat | Запускает dart_apitool diff против предыдущего тега/версии в RegHub и проверяет миграции plg\_\* линтером ZeroDowntimeSqlLint<sup>116</sup>. |

### 6.2. Конвейер axioma_cli 2.0, DevPlayground и мгновенные контрактные тесты

Утилита axioma_cli 2.0 компилируется в нативный самодостаточный исполняемый файл через dart build cli и устанавливается командой dart install (при вызове дочерних процессов dart test и dart format внутри AOT-бинарника используется package:cli_util вместо Platform.resolvedExecutable, что предотвращает рекурсивное порождение процесса самого CLI<sup>14</sup>):

1.  **Инициализация с ИИ-контекстом (axioma create module \<plg_key\>):** создаёт проект Dart ^3.13.0 и сразу генерирует файлы CLAUDE.md, AGENTS.md, .cursor/rules/axioma_sdk.mdc и .mcp.json с прописанным axioma_dev_mcp (по образцу artisan boost:install и wmill init<sup>22</sup>).

2.  **Локальный стенд DevPlayground (axioma dev):** запускает хост-оболочку Flutter с мгновенным Stateful Hot-Reload (\< 150 мс) поверх локальной БД SQLite 3.46+ и расширенного FakeAxiomaContext (\[EXISTING SDK\]), содержащего предзаполненное демо-предприятие (план счетов РСБУ, контрагенты, сотрудники, складские остатки и проведённые первичные документы). Панель разработчика в DevPlayground позволяет в 1 клик переключать активную роль (owner, chief_accountant, primary_accountant) для проверки PDP, инспектировать дерево AXF v1, замерять число Wasm-инструкций PostingContributor (по аналогии с профилировщиком Shopify CLI<sup>63</sup>) и просматривать сгенерированный SQL.

3.  **Изолированные контрактные тесты за \< 500 мс (axioma test):** пакет axioma_dev_runtime предоставляет тестовый раннер AxiomaTestHarness, стартующий из предкомпилированного снапшота Dart VM над SQLite :memory: без сетевых сервисов и без Docker (в то время как запуск конфигурации в 1С:EDT требует гигабайтов памяти и долгой инициализации сеанса<sup>96</sup>). Вызов await harness.verifyModuleContract(fleetManagementModule) за 150–350 мс автоматически проверяет сериализацию AxiomaIR, 2D-бюджет AXF, сходимость дебета/кредита и сторно документа, идемпотентность команд, запрет чтения чувствительных записей и покрытие всех запросов индексами, а с интеграцией dart_diff перезапускает только затронутые изменением файлы тестов<sup>118</sup>.

4.  **Пакетная сборка и дистрибуция (axioma package build / publish):** упаковывает проверенный манифест, axioma_ir.json, ir_keys.json, шаблоны Typst, forward-only миграции и детерминированный module_hooks.wasm в подписанный бандл .afpkg для публикации в облачный RegHub либо офлайн-установки у On-Prem заказчика.

## 7. Полный DDL подсистемы Studio/CustomEntities и решения всех 10 граничных сценариев

### 7.1. ER-диаграмма и полный DDL таблиц cst\_\* и studio\_\*

Схема данных спроектирована так, чтобы таблицы cst\_\* в axioma_data (\[UPSTREAM PR IN ERP-SDK\]) и таблицы управления ревизиями studio\_\* в axioma_studio (\[NEW STUDIO MODULE\]) работали без единого ALTER TABLE при пользовательских доработках и без потерь переносились между Cloud PostgreSQL 19 и Offline SQLite 3.46+.

> Фрагмент кода
>
> erDiagram\
> STUDIO_PACKAGES \|\|--o{ STUDIO_REVISIONS : "хранит историю версий"\
> STUDIO_PACKAGES \|\|--o{ CST_ENTITY_DEFS : "определяет сущности"\
> CST_ENTITY_DEFS \|\|--o{ CST_RECORDS : "содержит записи и шапки"\
> CST_RECORDS \|\|--o{ CST_LINES : "включает строки ТЧ"\
> CST_RECORDS \|\|--o{ CST_REF_EDGES : "фиксирует ссылки"\
> CST_ENTITY_DEFS \|\|--o{ STUDIO_INDEX_JOBS : "планирует индексы"\
> \
> STUDIO_PACKAGES {\
> text org_id PK\
> text package_key PK\
> text storage_tier\
> int active_version\
> text git_remote_url\
> }\
> STUDIO_REVISIONS {\
> text org_id PK\
> text package_key PK\
> int version PK\
> text status\
> text ir_sha256\
> jsonb axioma_ir_json\
> }\
> CST_ENTITY_DEFS {\
> text org_id PK\
> text entity_key PK\
> text entity_kind\
> text lifecycle_state\
> jsonb spec_json\
> }\
> CST_RECORDS {\
> text org_id PK\
> text entity_key PK\
> text id PK\
> smallint is_sandbox PK\
> text status\
> smallint is_sensitive\
> date valid_from PK\
> timestamptz tx_from PK\
> jsonb data_json\
> }\
> CST_LINES {\
> text org_id PK\
> text entity_key PK\
> text record_id PK\
> text line_collection PK\
> int line_no PK\
> smallint is_sandbox PK\
> bigint amount_minor\
> jsonb data_json\
> }\
> CST_REF_EDGES {\
> text org_id PK\
> text src_entity_key PK\
> text src_record_id PK\
> text src_field_key PK\
> text dst_entity_key PK\
> text dst_record_id PK\
> smallint is_posted_lock\
> }

#### Нормативный DDL для PostgreSQL 19 (Cloud SaaS / On-Prem Server)

> SQL
>
> -- \[UPSTREAM PR IN ERP-SDK: axioma_data\] + \[NEW STUDIO MODULE: axioma_studio\]\
> CREATE SCHEMA IF NOT EXISTS axioma_sec;\
> \
> -- Некоррелируемые STABLE-аксессоры сессионных переменных для вычисления через InitPlan (1 раз на запрос!)\
> CREATE OR REPLACE FUNCTION axioma_sec.current_org_id()\
> RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = '' AS \$\$\
> SELECT NULLIF(pg_catalog.current_setting('axioma.org_id', true), '');\
> \$\$;\
> \
> CREATE OR REPLACE FUNCTION axioma_sec.can_read_sensitive()\
> RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path = '' AS \$\$\
> SELECT COALESCE(NULLIF(pg_catalog.current_setting('axioma.can_read_sensitive', true), '')::boolean, false);\
> \$\$;\
> \
> -- 1. Реестр пакетов кастомизации тенанта и их связи с Git\
> CREATE TABLE studio_packages (\
> org_id text NOT NULL,\
> package_key text NOT NULL,\
> origin_kind text NOT NULL CHECK (origin_kind IN ('tenant_studio', 'git_linked', 'promoted_module')),\
> storage_tier text NOT NULL DEFAULT 'zero_ddl_cst' CHECK (storage_tier IN ('zero_ddl_cst', 'plugin_physical')),\
> active_version integer NOT NULL DEFAULT 0,\
> git_remote_url text,\
> git_branch text,\
> ir_keys_json jsonb NOT NULL DEFAULT '{}'::jsonb,\
> created_at timestamptz NOT NULL DEFAULT now(),\
> updated_at timestamptz NOT NULL DEFAULT now(),\
> PRIMARY KEY (org_id, package_key)\
> );\
> \
> -- 2. Неизменяемые версионные слепки AxiomaIR (Publish vN и мгновенный Rollback)\
> CREATE TABLE studio_revisions (\
> org_id text NOT NULL,\
> package_key text NOT NULL,\
> version integer NOT NULL,\
> status text NOT NULL CHECK (status IN ('draft', 'validated', 'published', 'rolled_back', 'archived')),\
> ir_sha256 text NOT NULL,\
> axioma_ir_json jsonb NOT NULL,\
> axf_budget_report_json jsonb NOT NULL,\
> author_actor_id text NOT NULL,\
> published_at timestamptz,\
> created_at timestamptz NOT NULL DEFAULT now(),\
> PRIMARY KEY (org_id, package_key, version),\
> FOREIGN KEY (org_id, package_key) REFERENCES studio_packages (org_id, package_key) ON DELETE RESTRICT\
> );\
> \
> -- 3. Определения активных пользовательских сущностей (Zero-DDL)\
> CREATE TABLE cst_entity_defs (\
> org_id text NOT NULL,\
> entity_key text NOT NULL,\
> entity_kind text NOT NULL CHECK (entity_kind IN ('catalog', 'document', 'register')),\
> package_key text NOT NULL,\
> schema_version integer NOT NULL,\
> lifecycle_state text NOT NULL DEFAULT 'active' CHECK (lifecycle_state IN ('active', 'deprecated_readonly', 'archived')),\
> spec_json jsonb NOT NULL,\
> created_at timestamptz NOT NULL DEFAULT now(),\
> updated_at timestamptz NOT NULL DEFAULT now(),\
> PRIMARY KEY (org_id, entity_key),\
> FOREIGN KEY (org_id, package_key) REFERENCES studio_packages (org_id, package_key) ON DELETE RESTRICT\
> );\
> \
> -- 4. Универсальное типизированное битемпоральное хранилище справочников и шапок документов\
> CREATE TABLE cst_records (\
> org_id text NOT NULL,\
> entity_key text NOT NULL,\
> id text NOT NULL,\
> is_sandbox smallint NOT NULL DEFAULT 0 CHECK (is_sandbox IN (0, 1)),\
> code text,\
> name text,\
> doc_number text,\
> business_date date,\
> status text NOT NULL DEFAULT 'draft' CHECK (status IN ('active', 'draft', 'posted', 'reversed', 'archived')),\
> posted_version integer NOT NULL DEFAULT 0,\
> is_sensitive smallint NOT NULL DEFAULT 0 CHECK (is_sensitive IN (0, 1)),\
> cost_center_id text,\
> valid_from date NOT NULL DEFAULT DATE '1970-01-01',\
> valid_to date NOT NULL DEFAULT DATE '9999-12-31',\
> tx_from timestamptz NOT NULL DEFAULT now(),\
> tx_to timestamptz NOT NULL DEFAULT TIMESTAMPTZ '9999-12-31 23:59:59.999999+00',\
> data_json jsonb NOT NULL DEFAULT '{}'::jsonb,\
> ext_json jsonb NOT NULL DEFAULT '{}'::jsonb,\
> PRIMARY KEY (org_id, entity_key, id, is_sandbox, valid_from, tx_from),\
> FOREIGN KEY (org_id, entity_key) REFERENCES cst_entity_defs (org_id, entity_key) ON DELETE RESTRICT\
> );\
> \
> CREATE INDEX idx_cst_records_lookup\
> ON cst_records (org_id, entity_key, is_sandbox, status, business_date DESC);\
> \
> CREATE INDEX idx_cst_records_bitemporal\
> ON cst_records (org_id, entity_key, id, is_sandbox, valid_from, valid_to, tx_from, tx_to);\
> \
> CREATE INDEX idx_cst_records_data_gin\
> ON cst_records USING gin (data_json jsonb_path_ops);\
> \
> -- 5. Хранилище строк табличных частей кастомных документов (с нативными колонками сумм и количеств)\
> CREATE TABLE cst_lines (\
> org_id text NOT NULL,\
> entity_key text NOT NULL,\
> record_id text NOT NULL,\
> line_collection text NOT NULL,\
> line_no integer NOT NULL,\
> is_sandbox smallint NOT NULL DEFAULT 0 CHECK (is_sandbox IN (0, 1)),\
> item_ref_id text,\
> amount_minor bigint NOT NULL DEFAULT 0,\
> qty_scaled bigint NOT NULL DEFAULT 0,\
> data_json jsonb NOT NULL DEFAULT '{}'::jsonb,\
> PRIMARY KEY (org_id, entity_key, record_id, line_collection, line_no, is_sandbox)\
> );\
> \
> CREATE INDEX idx_cst_lines_agg\
> ON cst_lines (org_id, entity_key, is_sandbox, record_id, line_collection) INCLUDE (amount_minor, qty_scaled);\
> \
> -- 6. Хранилище движений пользовательских регистров накопления (Zero-DDL)\
> CREATE TABLE cst_reg_movements (\
> org_id text NOT NULL,\
> register_key text NOT NULL,\
> id text NOT NULL,\
> is_sandbox smallint NOT NULL DEFAULT 0 CHECK (is_sandbox IN (0, 1)),\
> business_date date NOT NULL,\
> recorder_doc_id text NOT NULL,\
> direction smallint NOT NULL CHECK (direction IN (1, -1)),\
> dim_hash text NOT NULL,\
> dims_json jsonb NOT NULL,\
> amount_minor bigint NOT NULL DEFAULT 0,\
> qty_scaled bigint NOT NULL DEFAULT 0,\
> res_json jsonb NOT NULL DEFAULT '{}'::jsonb,\
> PRIMARY KEY (org_id, register_key, id, is_sandbox)\
> );\
> \
> CREATE INDEX idx_cst_reg_movements_slice\
> ON cst_reg_movements (org_id, register_key, is_sandbox, dim_hash, business_date);\
> \
> -- 7. Граф межсущностных ссылок для защиты исторической целостности проведённых периодов\
> CREATE TABLE cst_ref_edges (\
> org_id text NOT NULL,\
> src_entity_key text NOT NULL,\
> src_record_id text NOT NULL,\
> src_field_key text NOT NULL,\
> dst_entity_key text NOT NULL,\
> dst_record_id text NOT NULL,\
> is_posted_lock smallint NOT NULL DEFAULT 0 CHECK (is_posted_lock IN (0, 1)),\
> PRIMARY KEY (org_id, src_entity_key, src_record_id, src_field_key, dst_entity_key, dst_record_id)\
> );\
> \
> CREATE INDEX idx_cst_ref_edges_target_lock\
> ON cst_ref_edges (org_id, dst_entity_key, dst_record_id, is_posted_lock);\
> \
> -- 8. Очередь асинхронных функциональных индексов StudioIndexManager (CREATE INDEX CONCURRENTLY)\
> CREATE TABLE studio_index_jobs (\
> job_id text PRIMARY KEY,\
> org_id text NOT NULL,\
> entity_key text NOT NULL,\
> field_key text NOT NULL,\
> index_name text NOT NULL UNIQUE,\
> ddl_statement text NOT NULL,\
> status text NOT NULL CHECK (status IN ('queued', 'building', 'ready', 'failed')),\
> attempts integer NOT NULL DEFAULT 0,\
> created_at timestamptz NOT NULL DEFAULT now()\
> );\
> \
> -- 9. Обязательный контур PG FORCE ROW LEVEL SECURITY (AS RESTRICTIVE + InitPlan)\
> DO \$\$\
> DECLARE\
> t text;\
> BEGIN\
> FOREACH t IN ARRAY ARRAY\[\
> 'studio_packages', 'studio_revisions', 'cst_entity_defs',\
> 'cst_records', 'cst_lines', 'cst_reg_movements', 'cst_ref_edges', 'studio_index_jobs'\
> \] LOOP\
> EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY;', t);\
> EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY;', t);\
> EXECUTE format('DROP POLICY IF EXISTS rls\_%I_tenant_restrictive ON %I;', t, t);\
> EXECUTE format(\
> 'CREATE POLICY rls\_%I_tenant_restrictive ON %I AS RESTRICTIVE FOR ALL TO app_runtime '\
> 'USING (org_id = (SELECT axioma_sec.current_org_id())) '\
> 'WITH CHECK (org_id = (SELECT axioma_sec.current_org_id()));', t, t\
> );\
> EXECUTE format('DROP POLICY IF EXISTS rls\_%I_tenant_permissive ON %I;', t, t);\
> EXECUTE format(\
> 'CREATE POLICY rls\_%I_tenant_permissive ON %I AS PERMISSIVE FOR ALL TO app_runtime '\
> 'USING (org_id = (SELECT axioma_sec.current_org_id())) '\
> 'WITH CHECK (org_id = (SELECT axioma_sec.current_org_id()));', t, t\
> );\
> END LOOP;\
> END \$\$;\
> \
> DROP POLICY IF EXISTS rls_cst_records_sensitive_restrictive ON cst_records;\
> CREATE POLICY rls_cst_records_sensitive_restrictive ON cst_records\
> AS RESTRICTIVE FOR SELECT TO app_runtime\
> USING (is_sensitive = 0 OR (SELECT axioma_sec.can_read_sensitive()));

В профиле **Standalone SQLite 3.46+** (STRICT-таблицы Drift 2.34<sup>7</sup>) все 8 таблиц имеют идентичные имена и первичные ключи: jsonb отображается в TEXT NOT NULL CHECK (json_valid(...))<sup>7</sup>, smallint и bigint — в INTEGER, даты/метки времени — в ISO-8601 TEXT, а StudioIndexManager синхронно строит частичные индексы выражений ON cst_records(org_id, entity_key, (json_extract(data_json, '\$.field_key'))) WHERE entity_key = '...' AND is_sandbox = 0<sup>7</sup>.

### 7.2. Решения всех 10 граничных сценариев расширяемости

| **№** | **Граничный сценарий** | **Инженерный механизм разрешения и гарантия инварианта** |
|----|----|----|
| **1** | Клиент добавил 15 полей и вкладку в системный документ Реализация (УПД), после чего вышло мажорное обновление AiFina и налогового пакета .atcp. | Кастомизация клиента хранится исключительно как аддитивный дельта-оверлей SlotContribution в studio_revisions для типизированных слотов \#ext_fields и \#plugin_tabs, а данные 15 полей лежат в ext.cst_tenant.\* (ext_field_def — \[EXISTING SDK\]). Обновление ядра и .atcp заменяет базовую схему core.sales_invoice и печатную/XML-логику УПД, после чего axioma_ui динамически монтирует слоты клиента поверх новой версии базового экрана (0 мердж-конфликтов, 0 снятия с поддержки). |
| **2** | Сторонний модуль пытается добавить 12 пунктов в главное меню и 40 виджетов на главный экран владельца. | Срабатывает двухуровневый **AXF Composition Budget Gate (D37–D39)**: (а) статический гейт axioma_cli build и модерации RegHub отклоняет сборку любого одного пакета с \> 2 корневыми пунктами навигации или \> 4 KPI-виджетами с ошибкой AxfBudgetExceededError; (б) при одновременной установке множества модулей рантайм-арбитр axioma_ui удерживает верхнюю навигацию в пределах ≤ 9 разделов (7±2), сворачивая низкоприоритетные пункты в палитру «Все разделы (⌘K)», а лишние виджетами переводит в отложенный блок с ленивой подгрузкой deferLoading<sup>26</sup>. |
| **3** | Бизнес-аналитик удалил в Конструкторе пользовательское поле или справочник, на элементы которого ссылаются проведённые в прошлом квартале документы. | При проведении документов CommandBus фиксирует все исходящие ссылки в cst_ref_edges с флагом is_posted_lock = 1<sup>7</sup>, а таблица cst_records защищена внешним ключом ON DELETE RESTRICT. Гейт SchemaCompatibilityGate за \< 1 мс обнаруживает блокирующие ссылки по индексу idx_cst_ref_edges_target_lock, запрещает физический DELETE и переводит сущность/поле в состояние **deprecated_readonly**<sup>76</sup>: создание новых ссылок скрывается, но все документы прошлого квартала, asOf-срезы и отчёты сохраняют 100% исторической точности. |
| **4** | Разработчик плагина написал во Fluent Query DSL выборку по счёту 70 (зарплата) и вызвал её от лица primary_accountant (is_sensitive скрыто). | Прямой SQL в плагинах заблокирован линтом axioma_no_raw_sql и отсутствием публичного доступа к соединению БД. Внутри axioma_data проход MandatorySecurityRewriter принудительно врезает (je.is_sensitive = 0 OR :\_\_pdp_read_sensitive = 1) в обе ветки разворота проводок \_\_gl_legs до GROUP BY: как верифицировано на эталонной выборке<sup>7</sup>, для primary_accountant скрывается не только сам счёт 70, но и корреспондирующий зарплатный оборот Дт 20 Кт 70 (исключая косвенную утечку ФОТ через сумму затрат счёта 20!), а в PG 19 это дублируется политикой AS RESTRICTIVE под FORCE ROW LEVEL SECURITY<sup>8</sup>. |
| **5** | Модуль подписывается на проведение БанковскаяВыписка и бросает исключение или зависает в бесконечном цикле. | Расширения разделены по контурам: (а) синхронный PostingContributor исполняется внутри детерминированной песочницы WebAssembly без сети и часов с жёстким лимитом **10 000 000 инструкций** и 16 МБ памяти (паттерн Shopify Functions<sup>63</sup>) внутри SAVEPOINT — бесконечный цикл обрывается за \< 15 мс без зависания воркера и без удержания блокировок БД; (б) внешние интеграционные хуки (AfterCommittedEvent) вызываются асинхронно через Transactional Outbox с таймаутом и Circuit Breaker, поэтому сбой плагина никогда не роняет проведение банковской выписки. |
| **6** | Два независимых модуля из RegHub (conf_logistics и conf_warehouse) одновременно расширяют документ Реализация своими аналитиками и вкладками. | Коллизии имён исключены жёстким неймспейсингом: реквизиты изолированы в ext.conf_logistics.\* и ext.conf_warehouse.\*, таблицы — в plg_conf_logistics\_\* и plg_conf_warehouse\_\*, права — префиксом модуля<sup>50</sup>. Композитор axioma_ui сортирует вкладки в \#plugin_tabs и поля в \#ext_fields по детерминированному ключу (tenant_pin_order, slot_priority, module_key ASC), а их PostingContributor-хуки вызываются последовательно над иммутабельным снимком документа с правом записи только в собственные/разрешённые регистры. |
| **7** | Перенос кастомизированной в AiFina Studio облачной базы клиента в локальный Standalone SQLite через ModeMigration. | Поскольку кастомизации AiFina Studio не создают динамических PG-схем (workspace\_{uuid}<sup>72</sup>) и не требуют серверной перекомпиляции, ModeMigration копирует строки таблиц studio_packages, studio_revisions, cst\_\* и ext_field_def напрямую в локальный файл SQLite 3.46+ (STRICT), перестраивает локальные индексы json_extract по cst_entity_defs<sup>7</sup> и переносит .afpkg с Wasm-хуками — все кастомные справочники, формы, печатные макеты Typst и отчёты работают 100% автономно без интернета. |
| **8** | Экспорт созданного через ИИ в браузерном AiFina Studio решения в Git-репозиторий для доработки программистом в IDE и обратный деплой. | Команда axioma studio pull выгружает опубликованный AxiomaIrBundle и через StudioAstPatcher генерирует идиоматичный пакет на axioma_dev_sdk 2.0 с реестром ir_keys.json<sup>11</sup>. Разработчик дописывает сложную логику на Dart 3.13 в Cursor / VS Code с axioma_dev_mcp, компилирует module_hooks.wasm и выполняет axioma studio push: в AiFina Studio создаётся новая ревизия v(N+1), где программный хук защищён от затирания, а декларативные поля, таблицы и Typst-шаблоны остаются открытыми для дальнейшей визуальной правки с обратной синхронизацией в Git. |
| **9** | Сложный аналитический запрос модуля с соединением двух табличных частей документа (товары + услуги). | Грамматика axioma_query_dsl запрещает нелокализованный SUM() поверх плоского соединения дочерних коллекций 1:N<sup>89</sup>. Табличные части подключаются через withChildAggregates(goodsLines, ...) и withChildAggregates(serviceLines, ...), которые компилятор axioma_data гарантированно сворачивает в независимые CTE \_\_agg_goods и \_\_agg_services с GROUP BY org_id, doc_id до соединения с шапкой<sup>6</sup>, математически исключая chasm trap. |
| **10** | Обновление версии стороннего модуля в RegHub с миграцией его таблицы plg\_\* на 500 тенантах без даунтайма и проверкой N-1. | Пайплайн публикации в RegHub проверяет обратную совместимость публичного контракта через dart-apitool diff<sup>116</sup> и верифицирует SQL-миграцию линтером ZeroDowntimeSqlLint: разрешены только паттерн **Expand / Contract**, ADD COLUMN IF NOT EXISTS, неблокирующий CREATE INDEX CONCURRENTLY и двухшаговое добавление ограничений ADD CONSTRAINT ... NOT VALID → VALIDATE CONSTRAINT<sup>10</sup>. Оркестратор миграций исполняет каждый шаг на shared-таблице plg\_\* с SET lock_timeout = '2s' и экспоненциальным ретраем с jitter<sup>19</sup>, исключая образование очередей блокировок на всех 500 тенантах. |

#### Источники

1.  «Расширения конфигураций. Адаптация прикладных решений с, [<u>https://books.yandex.ru/books/IkwTWeOI/read-online</u>](https://books.yandex.ru/books/IkwTWeOI/read-online)

2.  Синтаксис текста запросов \| 1С:Шина, [<u>https://1cmycloud.com/console/help/esb/docs/topics/query-syntax/</u>](https://1cmycloud.com/console/help/esb/docs/topics/query-syntax/)

3.  Dart language evolution, [<u>https://dart.dev/resources/language/evolution</u>](https://dart.dev/resources/language/evolution)

4.  Dart Dot Shorthand Syntax: Cleaner Enum and Static Member, [<u>https://blog.redlinesoft.net/posts/dart-dot-shorthand-syntax/</u>](https://blog.redlinesoft.net/posts/dart-dot-shorthand-syntax/)

5.  [<u>https://supercode.sh/en/skills/dart-lang/skills/dart-use-primary-constructors</u>](https://supercode.sh/en/skills/dart-lang/skills/dart-use-primary-constructors)

6.  PostgreSQL View Optimization: Fix Slow Aggregation Queries, [<u>https://www.openspaceservices.com/blog/software-engineering/postgre-sql-view-optimization-diagnosing-and-fixing-slow-aggregation-views-in-production</u>](https://www.openspaceservices.com/blog/software-engineering/postgre-sql-view-optimization-diagnosing-and-fixing-slow-aggregation-views-in-production)

7.  [<u>unknown_url</u>](http://docs.google.com/unknown_url)

8.  PostgreSQL Row Level Security for Multi-Tenant Apps \| Rakibul Islam, [<u>https://rakibahsan.xyz/blog/postgresql-row-level-security-multi-tenant-applications</u>](https://rakibahsan.xyz/blog/postgresql-row-level-security-multi-tenant-applications)

9.  Postgres row-level security - PermDock, [<u>https://www.permdock.com/docs/standards/postgres-rls</u>](https://www.permdock.com/docs/standards/postgres-rls)

10. Zero-Downtime Schema Migrations in PostgreSQL - Medium, [<u>https://medium.com/@antoniodipinto/zero-downtime-schema-migrations-in-postgresql-c138017e7f90</u>](https://medium.com/@antoniodipinto/zero-downtime-schema-migrations-in-postgresql-c138017e7f90)

11. ServiceNow Fluent Overview - GitHub Pages, [<u>https://servicenow.github.io/sdk/guides/fluent-overview</u>](https://servicenow.github.io/sdk/guides/fluent-overview)

12. ServiceNow Build Agent vs Traditional Development: Hidden, [<u>https://www.informativetechnicalcontent.com/2026/10/servicenow-build-agent-vs-traditional-development.html</u>](https://www.informativetechnicalcontent.com/2026/10/servicenow-build-agent-vs-traditional-development.html)

13. What's new - Dart programming language, [<u>https://dart.dev/resources/whats-new</u>](https://dart.dev/resources/whats-new)

14. Packaging and distributing Dart CLI tools, [<u>https://dart.dev/tools/cli-distribution</u>](https://dart.dev/tools/cli-distribution)

15. [<u>https://www.postgresql.org/docs/release/19.0/</u>](https://www.postgresql.org/docs/release/19.0/)

16. SQLite JSON Superpower: Virtual Columns + Indexing - DB Pro Blog, [<u>https://www.dbpro.app/blog/sqlite-json-virtual-columns-indexing</u>](https://www.dbpro.app/blog/sqlite-json-virtual-columns-indexing)

17. Get Excited About Postgres 18 \| Crunchy Data Blog, [<u>https://www.crunchydata.com/blog/get-excited-about-postgres-18</u>](https://www.crunchydata.com/blog/get-excited-about-postgres-18)

18. Documentation: 19: E.1. Release 19 - PostgreSQL, [<u>https://www.postgresql.org/docs/current/release-19.html</u>](https://www.postgresql.org/docs/current/release-19.html)

19. [<u>https://learnomate.org/zero-downtime-postgres-schema-migrations/</u>](https://learnomate.org/zero-downtime-postgres-schema-migrations/)

20. What Is v0 by Vercel? Plans, Models and Features (2026), [<u>https://nhimg.org/v0-by-vercel-guide</u>](https://nhimg.org/v0-by-vercel-guide)

21. Vercel MCP now supports the 2026-07-28 MCP specification, [<u>https://vercel.com/changelog/vercel-mcp-now-supports-the-2026-07-28-mcp-specification</u>](https://vercel.com/changelog/vercel-mcp-now-supports-the-2026-07-28-mcp-specification)

22. Laravel Boost: an MCP server for AI coding agents, [<u>https://laravel.com/php/ai/boost</u>](https://laravel.com/php/ai/boost)

23. ServiceNow/sdk: Fluent SDK - GitHub, [<u>https://github.com/ServiceNow/sdk</u>](https://github.com/ServiceNow/sdk)

24. Filament v5 Preview: What's Changing & How to Prepare, [<u>https://msaied.com/articles/filament-v5-preview-schema-unification-performance-shifts-and-how-to-prepare-1</u>](https://msaied.com/articles/filament-v5-preview-schema-unification-performance-shifts-and-how-to-prepare-1)

25. [<u>https://filamentphp.com/docs/5.x/actions/overview</u>](https://filamentphp.com/docs/5.x/actions/overview)

26. [<u>https://filament-34a8cf01.mintlify.app/5.x/schemas/overview</u>](https://filament-34a8cf01.mintlify.app/5.x/schemas/overview)

27. Filament resource, form en table uitgelegd (v4 en v5) - Coding.nl, [<u>https://coding.nl/blog/filament-resources-forms-tables-uitleg</u>](https://coding.nl/blog/filament-resources-forms-tables-uitleg)

28. FilamentPHP Version 4 — What to Expect - flanger.dev, [<u>https://flanger.dev/blog/post/filamentphp-version-4-what-to-expect</u>](https://flanger.dev/blog/post/filamentphp-version-4-what-to-expect)

29. bolero2024/filament-php-v5-skill - GitHub, [<u>https://github.com/bolero2024/filament-php-v5-skill/blob/main/skills/filament-development/SKILL.md</u>](https://github.com/bolero2024/filament-php-v5-skill/blob/main/skills/filament-development/SKILL.md)

30. Deprecation of YAML serialization in Source Control - Retool Docs, [<u>https://docs.retool.com/changelog/yaml-serialization-deprecation</u>](https://docs.retool.com/changelog/yaml-serialization-deprecation)

31. Toolscript - Retool Docs, [<u>https://docs.retool.com/source-control/concepts/toolscript</u>](https://docs.retool.com/source-control/concepts/toolscript)

32. Git in Appsmith: The Details behind Our Implementation, [<u>https://www.appsmith.com/blog/appsmith-git-internal-tools-2</u>](https://www.appsmith.com/blog/appsmith-git-internal-tools-2)

33. Overview - Appsmith Docs, [<u>https://docs.appsmith.com/build-apps/overview</u>](https://docs.appsmith.com/build-apps/overview)

34. windmill-cli-docs/README.md at main - GitHub, [<u>https://github.com/windmill-labs/windmill-cli-docs/blob/main/README.md</u>](https://github.com/windmill-labs/windmill-cli-docs/blob/main/README.md)

35. windmill-labs/write-workflow-as-code - Decision Hub, [<u>https://hub.decision.ai/skills/windmill-labs/write-workflow-as-code</u>](https://hub.decision.ai/skills/windmill-labs/write-workflow-as-code)

36. \[Task\]: State management of reactiveActions · Issue \#39849 - GitHub, [<u>https://github.com/appsmithorg/appsmith/issues/39849</u>](https://github.com/appsmithorg/appsmith/issues/39849)

37. windmill/openflow.openapi.yaml at main - GitHub, [<u>https://github.com/windmill-labs/windmill/blob/main/openflow.openapi.yaml</u>](https://github.com/windmill-labs/windmill/blob/main/openflow.openapi.yaml)

38. Windmill, scripts and flows as an internal tool - CodeWorlds, [<u>https://www.codeworlds.com/en/collections/windmill</u>](https://www.codeworlds.com/en/collections/windmill)

39. wmill.yaml reference - Windmill, [<u>https://www.windmill.dev/docs/advanced/cli/wmill-yaml-reference</u>](https://www.windmill.dev/docs/advanced/cli/wmill-yaml-reference)

40. Migrate Appsmith to Code: Full Playbook (2026) - RapidDev, [<u>https://www.rapidevelopers.com/no-code-to-code/how-to-migrate-appsmith-project-to-code-0a2ac</u>](https://www.rapidevelopers.com/no-code-to-code/how-to-migrate-appsmith-project-to-code-0a2ac)

41. Use Version Control in Retool \| Tutorial - RapidDev, [<u>https://www.rapidevelopers.com/retool-tutorial/how-to-use-version-control-in-retool</u>](https://www.rapidevelopers.com/retool-tutorial/how-to-use-version-control-in-retool)

42. I briefly tried windmill for a project that involved creating custom, [<u>https://news.ycombinator.com/item?id=38385349</u>](https://news.ycombinator.com/item?id=38385349)

43. Retool for Enterprise: Source Control Best Practices - Bold Tech Blog, [<u>https://blog.boldtech.dev/retool-source-control-best-practices/</u>](https://blog.boldtech.dev/retool-source-control-best-practices/)

44. Sync - Windmill, [<u>https://www.windmill.dev/docs/advanced/cli/sync</u>](https://www.windmill.dev/docs/advanced/cli/sync)

45. Salesforce Unlocked Packages Guide for Better Deployments, [<u>https://sfdcdevelopers.com/2025/11/17/guide-to-salesforce-unlocked-packages/</u>](https://sfdcdevelopers.com/2025/11/17/guide-to-salesforce-unlocked-packages/)

46. MCP Servers \| Toolkit \| Agentforce Vibes Developer Guide, [<u>https://developer.salesforce.com/docs/platform/agentforcevibes/guide/afv-mcp-servers.html</u>](https://developer.salesforce.com/docs/platform/agentforcevibes/guide/afv-mcp-servers.html)

47. Agentforce Vibes Meets Azure DevOps MCP: From ADO Work Items, [<u>https://medium.com/@ramaCloudDevOps/agentforce-vibes-meets-azure-devops-mcp-from-ado-work-items-to-custom-objects-without-leaving-vs-2369d349e558</u>](https://medium.com/@ramaCloudDevOps/agentforce-vibes-meets-azure-devops-mcp-from-ado-work-items-to-custom-objects-without-leaving-vs-2369d349e558)

48. Salesforce Data Model - WordPress.com, [<u>https://itsmedinesh31.wordpress.com/2020/03/15/salesforce-data-model/</u>](https://itsmedinesh31.wordpress.com/2020/03/15/salesforce-data-model/)

49. Platform Multitenant Architecture \| Get Started with Fundamentals, [<u>https://architect.salesforce.com/docs/architect/fundamentals/guide/platform-multitenant-architecture.html</u>](https://architect.salesforce.com/docs/architect/fundamentals/guide/platform-multitenant-architecture.html)

50. FlexiPage \| Metadata Types \| Metadata API Developer Guide, [<u>https://developer.salesforce.com/docs/platform/api-metadata/references/meta-types/metadata-flexipage.html</u>](https://developer.salesforce.com/docs/platform/api-metadata/references/meta-types/metadata-flexipage.html)

51. How to use Dynamic Forms in Salesforce – Quick Tutorial - YouTube, [<u>https://www.youtube.com/watch?v=44g2pAYzpKQ</u>](https://www.youtube.com/watch?v=44g2pAYzpKQ)

52. Understanding Multitenancy and the Architecture of the Salesforce, [<u>https://www.slideshare.net/slideshow/understanding-multitenancy-and-the-architecture-of-the-salesforce-platform/29330690</u>](https://www.slideshare.net/slideshow/understanding-multitenancy-and-the-architecture-of-the-salesforce-platform/29330690)

53. Metadata API Context MCP Server (Beta) - Salesforce Developers, [<u>https://developer.salesforce.com/docs/platform/agentforcevibes/guide/afv-apicontextmcp.html</u>](https://developer.salesforce.com/docs/platform/agentforcevibes/guide/afv-apicontextmcp.html)

54. Agentforce Vibes 2.0: Inside Salesforce's New Agentic IDE, [<u>https://www.manras.com/agentforce-vibes/</u>](https://www.manras.com/agentforce-vibes/)

55. Metadata source control in ServiceNow Studio, [<u>https://www.servicenow.com/docs/r/application-development/servicenow-studio-classic/source-control-in-servicenow-studio.html</u>](https://www.servicenow.com/docs/r/application-development/servicenow-studio-classic/source-control-in-servicenow-studio.html)

56. From Zero to Fluent: Local ServiceNow Development with the SDK, [<u>https://github.com/ServiceNow/sdk/discussions/64</u>](https://github.com/ServiceNow/sdk/discussions/64)

57. ServiceNow Fluent, [<u>https://www.servicenow.com/docs/r/api-reference/servicenow-fluent.html</u>](https://www.servicenow.com/docs/r/api-reference/servicenow-fluent.html)

58. ServiceNow Fluent is a big deal - Medium, [<u>https://adamhutton.medium.com/servicenow-fluent-is-a-big-deal-9c63f35bc5b7</u>](https://adamhutton.medium.com/servicenow-fluent-is-a-big-deal-9c63f35bc5b7)

59. What is Fluent API in serviceNow ? Isn't it increasing development, [<u>https://www.reddit.com/r/servicenow/comments/1rh7n74/what_is_fluent_api_in_servicenow_isnt_it/</u>](https://www.reddit.com/r/servicenow/comments/1rh7n74/what_is_fluent_api_in_servicenow_isnt_it/)

60. About Shopify Functions, [<u>https://shopify.dev/docs/apps/build/functions</u>](https://shopify.dev/docs/apps/build/functions)

61. Shopify Upgrades Checkout Blocks to Polaris Web Components, [<u>https://www.infoq.com/news/2026/10/shopify-web-components/</u>](https://www.infoq.com/news/2026/10/shopify-web-components/)

62. Shopify MCP, [<u>https://shopify.dev/docs/api/shopify-mcp</u>](https://shopify.dev/docs/api/shopify-mcp)

63. Optimize instruction counts - Shopify Dev Docs, [<u>https://shopify.dev/docs/apps/build/functions/optimize-instruction-counts</u>](https://shopify.dev/docs/apps/build/functions/optimize-instruction-counts)

64. Shopify Functions, What Belongs In One - Agentic AI, [<u>https://edm-uk.com/shopify/functions</u>](https://edm-uk.com/shopify/functions)

65. Shopify Functions in Production 2026: 5 Patterns That Scale, [<u>https://no7software.co.uk/blog/shopify-functions-production</u>](https://no7software.co.uk/blog/shopify-functions-production)

66. Tiered pricing with Rust and WebAssembly Shopify Functions, [<u>https://jameswross.com/writing/shopify-functions-rust-wasm/</u>](https://jameswross.com/writing/shopify-functions-rust-wasm/)

67. Shopify Functions Explained (2026): Uses, Limits, Plans - eSEOspace, [<u>https://eseospace.com/blog/shopify-functions-explained/</u>](https://eseospace.com/blog/shopify-functions-explained/)

68. Testing Shopify Functions: Fixtures, Instruction Budgets and CI, [<u>https://www.insiteful.com.au/shopify-functions-testing/</u>](https://www.insiteful.com.au/shopify-functions-testing/)

69. Troubleshooting Shopify Function Execution Limits: From JavaScript, [<u>https://www.willwright.tech/posts/debug-shopify-function-execution</u>](https://www.willwright.tech/posts/debug-shopify-function-execution)

70. Functions maximum instructions make it unusable for something, [<u>https://community.shopify.com/t/functions-maximum-instructions-make-it-unusable-for-something-complex/299896</u>](https://community.shopify.com/t/functions-maximum-instructions-make-it-unusable-for-something-complex/299896)

71. Custom Field - Frappe Documentation, [<u>https://docs.frappe.io/erpnext/custom-field</u>](https://docs.frappe.io/erpnext/custom-field)

72. Twenty: Building a CRM where the data model is runtime, not code, [<u>https://www.codeline.co/thoughts/repo-review/2024/twenty-open-source-crm</u>](https://www.codeline.co/thoughts/repo-review/2024/twenty-open-source-crm)

73. fields.\*.before etc. should run before ALTER TABLE statements \#7946, [<u>https://github.com/directus/directus/issues/7946</u>](https://github.com/directus/directus/issues/7946)

74. frappe/studio: Visual App Builder for the Frappe Framework - GitHub, [<u>https://github.com/frappe/studio</u>](https://github.com/frappe/studio)

75. Mastering ERPNext 16: The Complete Guide to Custom App, [<u>https://davidmuraya.com/blog/develop-erpnext-custom-app/</u>](https://davidmuraya.com/blog/develop-erpnext-custom-app/)

76. Collections - Directus, [<u>https://directus.com/docs/guides/data-model/collections</u>](https://directus.com/docs/guides/data-model/collections)

77. Collections API - Directus Docs, [<u>https://directus.com/docs/api/collections</u>](https://directus.com/docs/api/collections)

78. Own Database · Issue \#3790 · twentyhq/twenty - GitHub, [<u>https://github.com/twentyhq/twenty/issues/3790</u>](https://github.com/twentyhq/twenty/issues/3790)

79. Allow customization of \`user_category\` field options in User ... - GitHub, [<u>https://github.com/frappe/lms/issues/2113</u>](https://github.com/frappe/lms/issues/2113)

80. Did you know you can modify the fields in system collections?, [<u>https://community.directus.com/t/did-you-know-you-can-modify-the-fields-in-system-collections/1024</u>](https://community.directus.com/t/did-you-know-you-can-modify-the-fields-in-system-collections/1024)

81. How Multi-Tenant SaaS Apps Should Structure Their Postgres, [<u>https://medium.com/planetscale/how-multi-tenant-saas-apps-should-structure-their-postgres-database-and-when-to-shard-6ac1bd902a44</u>](https://medium.com/planetscale/how-multi-tenant-saas-apps-should-structure-their-postgres-database-and-when-to-shard-6ac1bd902a44)

82. Virtual DocTypes - Frappe Documentation, [<u>https://docs.frappe.io/framework/user/en/basics/doctypes/virtual-doctype</u>](https://docs.frappe.io/framework/user/en/basics/doctypes/virtual-doctype)

83. airtable notion database architecture \| Agensi, [<u>https://www.agensi.io/skills/airtable-notion-database-architecture</u>](https://www.agensi.io/skills/airtable-notion-database-architecture)

84. Airtable interface layout: Record detail, [<u>https://support.airtable.com/articles/5805061650-airtable-interface-layout-record-detail</u>](https://support.airtable.com/articles/5805061650-airtable-interface-layout-record-detail)

85. Airtable Interface Designer: The Complete Guide to Building Custom, [<u>https://www.business-automated.com/tutorials/airtable-interface-designer-guide</u>](https://www.business-automated.com/tutorials/airtable-interface-designer-guide)

86. Airtable Permissions: Roles, Interfaces, and Sharing - Jet Admin, [<u>https://www.jetadmin.io/blog/airtable-permissions/</u>](https://www.jetadmin.io/blog/airtable-permissions/)

87. Airtable Enterprise Architecture: Complete Blueprint - InAir Studio, [<u>https://inair.studio/scalable-secure-airtable-systems-for-enterprise-workflows-inair</u>](https://inair.studio/scalable-secure-airtable-systems-for-enterprise-workflows-inair)

88. Interface Designer permissions - Airtable Help Center, [<u>https://support.airtable.com/articles/2193541120-interface-designer-permissions</u>](https://support.airtable.com/articles/2193541120-interface-designer-permissions)

89. Aggregates - Malloy Documentation, [<u>https://docs.malloydata.dev/documentation/language/aggregates</u>](https://docs.malloydata.dev/documentation/language/aggregates)

90. TypeScript Type-Safe SQL Builders: Drizzle vs Kysely vs Prisma, [<u>https://medium.com/@2nick2patel2/typescript-type-safe-sql-builders-drizzle-vs-kysely-vs-prisma-accelerate-24408cc0692d</u>](https://medium.com/@2nick2patel2/typescript-type-safe-sql-builders-drizzle-vs-kysely-vs-prisma-accelerate-24408cc0692d)

91. Joins - Malloy Documentation, [<u>https://docs.malloydata.dev/documentation/language/join</u>](https://docs.malloydata.dev/documentation/language/join)

92. Fan-out & Symmetric Aggregates - sqlctx Docs - Sidequery, [<u>https://sidequery.dev/sqlctx/correctness-fanout</u>](https://sidequery.dev/sqlctx/correctness-fanout)

93. Mind the Trap As LLMs Guess the Data Model: Grain-Aware Guards, [<u>https://arxiv.org/html/2611.29009v1</u>](https://arxiv.org/html/2611.29009v1)

94. v0 by Vercel Review 2026: Latest Updates, Pricing & Limits - Taskade, [<u>https://www.taskade.com/blog/v0-review</u>](https://www.taskade.com/blog/v0-review)

95. Salesforce Admin's Guide to Model Context Protocol (MCP), [<u>https://www.salesforceben.com/salesforce-admins-guide-to-model-context-protocol-mcp/</u>](https://www.salesforceben.com/salesforce-admins-guide-to-model-context-protocol-mcp/)

96. EDT 1С: что это и как начать разработку - 1C-Only, [<u>https://1c-only.ru/baza-znaniy/edt-1c-nachalo-raboty-242/</u>](https://1c-only.ru/baza-znaniy/edt-1c-nachalo-raboty-242/)

97. Конструкторы запроса и ограничений доступа в 1С, [<u>https://cors.su/eto-interesno/konstruktory-zaprosa-i-ogranichenij-dostupa-v-1s/</u>](https://cors.su/eto-interesno/konstruktory-zaprosa-i-ogranichenij-dostupa-v-1s/)

98. Как самостоятельно обновить конфигурацию и платформу 1С?, [<u>https://is1c.ru/about/pc/article/kak-samostoyatelno-obnovit-konfiguratsiyu-i-platformu-1s/</u>](https://is1c.ru/about/pc/article/kak-samostoyatelno-obnovit-konfiguratsiyu-i-platformu-1s/)

99. Оптимизация регистров накопления - Habr, [<u>https://habr.com/ru/companies/otus/articles/989660/</u>](https://habr.com/ru/companies/otus/articles/989660/)

100. Не та 1С, которую вы знали: Полный гайд по технологии 1С - Habr, [<u>https://habr.com/ru/articles/993216/</u>](https://habr.com/ru/articles/993216/)

101. 1С:EDT: что это и зачем нужен для ИИ-разработки - B2C, [<u>https://b2cmsk.ru/stati/1s-edt-pochemu-bez-nego-ai-rabotaet-vslepuyu/</u>](https://b2cmsk.ru/stati/1s-edt-pochemu-bez-nego-ai-rabotaet-vslepuyu/)

102. Регистры накопления 1С 8.2 - Блог 1С разработчика, [<u>http://odines.blogspot.com/p/blog-page_24.html</u>](http://odines.blogspot.com/p/blog-page_24.html)

103. MCP-серверы и AI-инструменты для 1С - 1C AI Dev Tools, [<u>https://aitools1c.dev/tools/</u>](https://aitools1c.dev/tools/)

104. Основные особенности \| Язык 1С:Элемент, [<u>https://1cmycloud.com/console/help/lang/docs/topics/general-features/</u>](https://1cmycloud.com/console/help/lang/docs/topics/general-features/)

105. Карликовый желтый гигант / Комментарии / Хабр, [<u>https://habr.com/ru/articles/891092/comments/</u>](https://habr.com/ru/articles/891092/comments/)

106. Разработка веб-приложений на технологии 1С:Предприятие, [<u>https://infostart.ru/1c/articles/2462524/</u>](https://infostart.ru/1c/articles/2462524/)

107. Разработка на технологии 1С:Предприятие.Элемент, [<u>https://uc1.1c.ru/course/razrabotka-na-tehnologii-1s-predpriyatie-element/</u>](https://uc1.1c.ru/course/razrabotka-na-tehnologii-1s-predpriyatie-element/)

108. 1С:Элемент. Практика разработки на примере проекта, [<u>https://infostart.ru/1c/articles/2362696/</u>](https://infostart.ru/1c/articles/2362696/)

109. Подробное руководство по контейнеризации в Linux и Windows, [<u>https://rarus.ru/publications/20251031-ot-ekspertov-docker-manual-1c-790225/</u>](https://rarus.ru/publications/20251031-ot-ekspertov-docker-manual-1c-790225/)

110. bia-technologies/vscode-xbslplugin: Плагин поддержки кода на, [<u>https://github.com/bia-technologies/vscode-xbslplugin</u>](https://github.com/bia-technologies/vscode-xbslplugin)

111. Fan and Chasm Traps: Definition & Prevention \| Coginiti, [<u>https://coginiti.co/glossary/fan-chasm-traps/</u>](https://coginiti.co/glossary/fan-chasm-traps/)

112. Announcing Dart 3.13 \| The Dart Blog - Dart 中文文档, [<u>https://dart.cn/blog/announcing-dart-3-13</u>](https://dart.cn/blog/announcing-dart-3-13)

113. Flexible business reporting with Typst \| HeroBM Blog, [<u>https://herobm.com/blog/flexible-business-reporting-with-typst</u>](https://herobm.com/blog/flexible-business-reporting-with-typst)

114. Postgres JSONB Columns and TOAST: A Performance Guide, [<u>https://www.snowflake.com/en/blog/engineering/postgres-jsonb-columns-and-toast/</u>](https://www.snowflake.com/en/blog/engineering/postgres-jsonb-columns-and-toast/)

115. typst-business-templates – Deterministic documents with Typst, [<u>https://casoon.github.io/typst-business-templates/</u>](https://casoon.github.io/typst-business-templates/)

116. dart_apitool \| Dart package - Pub.dev, [<u>https://pub.dev/packages/dart_apitool</u>](https://pub.dev/packages/dart_apitool)

117. dart_apitool updates - Devmil, [<u>https://devmil.de/2023/10/22/2023-10-22-dart-apitool-updates/</u>](https://devmil.de/2023/10/22/2023-10-22-dart-apitool-updates/)

118. dart_diff_cli - Dart API docs - pub.dev, [<u>https://pub.dev/documentation/dart_diff_cli/latest/</u>](https://pub.dev/documentation/dart_diff_cli/latest/)

119. Upgrading Drift - Simon Binder, [<u>https://drift.simonbinder.eu/guides/upgrading/</u>](https://drift.simonbinder.eu/guides/upgrading/)

120. JSON in SQLite: columns, functions, JSONB and indexes - FluentDB, [<u>https://www.fluentdb.ai/sqlite/json</u>](https://www.fluentdb.ai/sqlite/json)
