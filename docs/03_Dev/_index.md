---
type: index
project: AiFina
created: 2026-05-30
updated: 2026-06-11
---

# 03_Dev: AiFina

| Файл | Содержание |
|:---|:---|
| [[Glossary Dev (AiFina)]] | Технические термины: tenant, draft/posted, sync_inbox, идемпотентность… |
| [[BRD (AiFina)]] | Требования v2: F-OPS/RPT/FCST/AI/OCR/INT-AIRESTO/EXP, допущения §8 |
| [[Architecture_AiFina]] | Serverpod 3.x multi-tenant, PostgreSQL+S3, клиенты web/mobile, входящие потоки |
| [[Database_Schema (AiFina)]] | Multi-tenant схема: журнал append-only, черновики, sync_inbox, бюджеты |
| [[API_Endpoints (AiFina)]] | Клиентский REST + **приёмный sync API** (зеркало контракта AiResto) |
| [[MCP_Tools (AiFina)]] | AI-tools: Tier 0 аналитика, Tier 1 draft-write; запреты; resources; SDK интеграторов |
| [[Integrations (AiFina)]] | AiResto, банки (CSV/API), 1С-экспорт, ЦБ-курсы, OCR, push |

## Зависимости

```yaml
# pubspec.yaml (целевые ключевые)
dependencies:
  axioma_erp_sdk:
    git: { url: <private>, ref: v1.0.0 }
  serverpod: ^3.x
```

## Репозитории

- `aifina_app` — этот продукт ([[ADR-002 Multi-Repo and Naming]])
- [[AxiomaErpSdk]] — приватное ядро (git-dependency)
- [[AiResto]] — источник операционных данных (sync-контракт)
