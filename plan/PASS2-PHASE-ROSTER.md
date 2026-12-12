# AiFina 2.0 PASS-2 — Таблица по фазам плана (P1..P12): Исполнитель ≠ Ревьюер

> **Роли всех 3 семейств моделей (Исполнитель ≠ Ревьюер на каждой карточке):**
> - **Scout (разведка живого HEAD / `ast-facts`):** `agy/gemini-4-hydrogen-low`.
> - **`Hydrogen xHigh` (Stage 1):** отключён по 2-Strike Auto-Fallback (`W4.3a`, `W4.3b`).
> - **Доменные / XML / Render / Assets / Studio / Migration карточки:** Исполнитель **`codex/gpt-6.3-astra`** → Ревьюер **`agy/gemini-4-neon-medium (:ro)`**.
> - **PG19 `FORCE RLS` / Dual-DB / OAuth / Crypto / TKS / Outbox карточки:** Исполнитель **`agy/gemini-4-neon-high/medium`** → Ревьюер **`codex/gpt-6.3-astra (:ro bwrap)`**.
> - **Фазы `P1..P3`, `P8`, `P10..P12`:** в `TECH_DEBT.md` нет открытых `[PASS-2]` хвостов.

| Карточка плана | Область | Открыто `[PASS-2]` | Scout | Stage 1 Исполнитель | Stage 2 Ревьюер (≠ Исполнитель) |
|---|---|---:|---|---|---|
| `P4.3a` | · PASS-1 | 6 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.3b` | USN and KUDIR persistence | 6 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.4a` | OSNO 25% + PBU 18/02 121n, AUSN 8%/20%, PSN 20M->15M->10M, Touris | 3 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.4b` | Dual-DB PG19/SQLite Wiring & Core Adapters for OSNO 25%, AUSN, PS | 4 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.5a` | statutory packs and corpus | 5 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.5b` | statutory runner and holding | 4 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.6a` | Law Watch and RegCloud | 4 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.6b` | Law Watch installation and publisher | 4 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P4.7a` | statutory submission core | 4 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P4.7b` |  | 5 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.1a` | Bank connectors and treasury | 3 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P5.1b` |  | 6 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P5.2a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.2b` |  | 5 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.3a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.3b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.4a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.4b` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.5a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.5b` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.6a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P5.6b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.1a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.1b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.2a` |  | 3 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P6.2b` |  | 2 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P6.3a` |  | 2 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P6.3b` |  | 2 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P6.4a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.4b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.5a` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.5b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.6a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.6b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.7a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.7b` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.8a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P6.8` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.1a` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.1b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.2a` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.2b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.3a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.3b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.4a` |  | 1 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.4b` |  | 2 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.5a` |  | 3 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.5b` |  | 1 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.6a` |  | 3 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.6b` |  | 2 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.7a` | · FAST_CORE | 3 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.7b` | · FAST_CORE | 18 | Hydrogen Low | **agy/gemini-4-neon-high/medium** | **codex/gpt-6.3-astra (:ro bwrap)** |
| `P7.8a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P7.8b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.1b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.1a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.2a` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.2b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.3a` |  | 3 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.3b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.4a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.4b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P8.5b` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P9.2a` | sibling admission | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P9.2b` | deal invoices | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P9.3b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P9.4a` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P9.5a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P9.6a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P10.2a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P11.3` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P10.2b` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P10.3a` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P10.4b` |  | 1 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P10.5b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |
| `P10.6b` |  | 2 | Hydrogen Low | **codex/gpt-6.3-astra (medium/high)** | **agy/gemini-4-neon-medium (:ro)** |

**Итого открыто `[PASS-2]` в `TECH_DEBT.md`:** 192
