# AiFina 2.0 PASS-2 — Complete Slice Roster (Executor / Reviewer / Scout)

> **Роли моделей (строго кросс-семейные):**
> - **Stage 0 Scout / Audits:** `agy/gemini-4-hydrogen-low` (быстрая разведка путей, `ast-facts`, аудит диска/дублей).
> - **Helium High (Stage 1):** новый исполнитель Tier A для ещё не начатых срезов. Hydrogen остаётся только read-only Scout.
> - **Lane C/D (Pure Domain / XML / Migration / Studio / Packs, PG19=false):** новые срезы исполняет **`agy/gemini-helium-high/medium`** → независимый ревьюер **`codex/gpt-6.3-astra (:ro bwrap)`**. Строки `DONE` сохраняют исторические назначения Astra → Neon.
> - **Lane A/B (PG19 FORCE RLS / Dual-DB / Store / Heavy API):** Исполнитель **`agy/gemini-4-neon-high/medium`** → независимый ревьюер **`codex/gpt-6.3-astra (:ro bwrap)`**.

| Wave | Slice | Scope | PG19 | Lane | Stage 1 Executor | Stage 2 Reviewer | Status |
|---|---|---|---|---|---|---|---|
| W1 | `W1.1` | single | PG19: true | Lane A | Neon High | gpt-6.3-astra (:ro) | **RUNNING (R3)** |
| W1 | `W1.2` | single | PG19: true | Lane A | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W1 | `W1.3` | single | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W2 | `W2.1a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W2 | `W2.1b` | slice b | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W2 | `W2.1c` | slice c | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W3 | `W3.1a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W3 | `W3.1b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.1c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.2a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.2b` | slice b | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W3 | `W3.2c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.3a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.3b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.3c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W3 | `W3.4` | single | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W4 | `W4.1a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W4 | `W4.1b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.1c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.2a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W4 | `W4.2b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.2c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.3a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W4 | `W4.3b` | slice b | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **Hard Stop R3 (0B/1M)** |
| W4 | `W4.3c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.4a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W4 | `W4.4b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.4c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.5a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.5b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.5c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.6a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.6b` | slice b | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W4 | `W4.6c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W4 | `W4.7a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W4 | `W4.7b` | slice b | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W4 | `W4.7c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.1a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.1b` | slice b | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **Lane B (R2 Neon High)** |
| W5 | `W5.2a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W5 | `W5.2b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.3a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.3b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.3c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.4a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.4b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.4c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.5a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.5b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.5c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.6a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.6b` | slice b | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W5 | `W5.6c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.7a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **Lane C (Astra Medium)** |
| W5 | `W5.7b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.7c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.8a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.8b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.8c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.9a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.9b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.9c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.10a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **Lane D (Astra Medium)** |
| W5 | `W5.10b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.10c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.11a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.11b` | slice b | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W5 | `W5.11c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W5 | `W5.12a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W5 | `W5.12b` | slice b | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W6 | `W6.1a` | slice a | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W6 | `W6.1b` | slice b | PG19: false | Lane C/D | gpt-6.3-astra (medium/high) | Neon Medium (:ro) | **DONE** |
| W6 | `W6.1c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.2a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W6 | `W6.2b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.2c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.3a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W6 | `W6.3b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.3c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.4a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.4b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.4c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.5a` | slice a | PG19: false | Lane C/D | agy/gemini-helium-high/medium | codex/gpt-6.3-astra (:ro bwrap) | **PENDING** |
| W6 | `W6.5b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.5c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.6a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.6b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.6c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.7a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.7b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.7c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.8a` | slice a | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.8b` | slice b | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W6 | `W6.8c` | slice c | PG19: true | Lane A/B | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W7 | `W7.1` | single | PG19: true | Lane A | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W7 | `W7.2` | single | PG19: true | Lane A | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W7 | `W7.3` | single | PG19: true | Lane A | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
| W7 | `W7.4` | single | PG19: true | Lane A | Neon High | gpt-6.3-astra (:ro) | **PENDING** |
