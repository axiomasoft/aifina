---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Brain abe941bc:05 - Projects/01 - Startups/Finbrain/03_Dev/04_SDK_and_MCP.md"
archive_git_blob: 7730369cbb40f37dda534155d79da3c3fb272059
---

# FinBrain SDK и MCP Server

Данный документ описывает требования к реализации SDK для сторонних разработчиков и MCP (Model Context Protocol) сервера для интеграции AI-ассистентов в рамках проекта FinBrain.

## Архитектура

Обе системы (SDK и MCP) строятся на базе общих компонентов из пакета **BrainKit**:
- `lib/src/sdk/` — базовые классы клиента и авторизации.
- `lib/src/mcp/` — обертка для развертывания MCP сервера и регистрации инструментов (Tools/Resources).

## 1. FinBrain SDK

SDK предназначен для интеграции FinBrain с внешними системами: 1С, банковскими клиентами (для загрузки выписок), CRM-системами и системами аналитики.

### Основные возможности SDK:
- **Аутентификация:** Поддержка API-ключей (Service Accounts) для B2B интеграций.
- **Работа с транзакциями:** Метод `create_journal_entry` для импорта проводок из внешних систем.
- **Справочники:** Синхронизация контрагентов (`sync_counterparties`) и плана счетов (`get_accounts`).
- **Отчетность:** Выгрузка сформированных отчетов (P&L, CashFlow).

## 2. FinBrain MCP Server

MCP Server позволяет AI-ассистентам (например, Claude, Cursor) напрямую взаимодействовать с бизнес-логикой FinBrain в качестве помощника финансового директора.

### Специфичные Tools (Инструменты)
FinBrain MCP Server регистрирует следующие инструменты в базовой обертке BrainKit:
- `get_account_balance(account_id, date)`: Получить остаток по конкретному счету на дату.
- `create_journal_entry(debit, credit, amount, description)`: Создать ручную проводку.
- `generate_pnl_report(period)`: Сгенерировать и вернуть P&L отчет за период.
- `find_anomalies(period)`: Запуск поиска подозрительных или дублирующихся транзакций.

### Специфичные Resources (Ресурсы)
- `accounts://plan`: Чтение плана счетов предприятия.
- `counterparties://list`: Доступ к справочнику контрагентов.

## Статус реализации
🟡 Проектирование абстракций в BrainKit.
