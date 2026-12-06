# P12.4 · Материал #24 — Протокол `af-app-bridge` (SEP-1865), Web `<iframe>` CSP, Flutter `telosnex_inappwebview`, 4-барьерный Kill-Switch `RegHub` и Apps 2B

> **Карточка задачи:** [`P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md`](../../P12.4-reghub-marketplace-wasi-bwrap-4barrier-killswitch-and-mor.md)
> **Нормативные спеки:** [`Spec v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`Spec v2/03 §3.2–3.3`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Spec v2/07 §2`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`af-app-bridge-sep1865.schema.json`](../../../../examples/schemas/af-app-bridge-sep1865.schema.json)
> **Статус:** Готовый механический чертёж для UI-изоляции SEP-1865 в `apps/aifina-web` и `apps/aifina-client`, 4-барьерного Kill-Switch `RegHub` (`< 5 ms`), 4-ролевого TUF (`tough >= 0.24.0`), `bwrap --tmpfs /run` и Apps 2B (`Standard Webhooks`, Outbox, `Idempotency-Key` 30d, Circuit Breaker).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Карта файлов (строго синхронизирована с `P12.4 §2 Locked Write Set`)

```text
/home/vostrikov/projects/aifina/
├── crates/aifina-rs/crates/
│   ├── aifina-reghub/                                            # #![forbid(unsafe_code)], Edition 2024
│   │   ├── Cargo.toml                                            # tough >= 0.24.0, arc-swap 1.7, ed25519-dalek 2.1, hmac 0.12, sha2 0.10, serde_json_canonicalizer =0.4.1
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── schema.rs                                         # Dual-DB DDL (SQLite >=3.54 STRICT + PG 19 FORCE RLS): reghub_*, plg_module_epoch, work_step_log, outbox_events
│   │   │   ├── moderation.rs                                     # Stage A + Stage B + проверка UI-манифеста SEP-1865 + запрет MF 2.0 для third_party
│   │   │   ├── tuf_verifier.rs                                   # RegHubTufRepositoryAndVerifier (tough >= 0.24.0, 2-из-3 HSM root.json, revocations.json, Air-Gap USB)
│   │   │   └── killswitch.rs                                     # FourBarrierKillSwitchCoordinator (< 5 ms), InFlightGuard, Apps2bCircuitBreaker, StandardWebhooksSigner
│   │   └── tests/
│   │       └── reghub_tuf_sandbox_and_4barrier_killswitch_dual_db.rs
│   ├── aifina-api/src/
│   │   ├── middleware/killswitch_guard.rs                        # Рубеж 1 Ingress: HTTP (после IdempotencyReplayProbe!) + rmcp POST /mcp/v1 (Mcp-Name, tools/list)
│   │   └── routes/reghub.rs                                      # Витрина RegHub, aifina/capability/mint, Outbox webhook dispatcher
│   ├── aifina-parser-sandbox/src/sandbox_runner.rs               # bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run + SIGKILL + fail-closed Win/macOS
│   └── aifina-store-pg/src/tenant_tx.rs                          # Рубеж 2: сверка plg_module_epoch.generation в прологе TenantTx (GUC axioma.module_epochs)
├── apps/aifina-web/src/extensions/
│   ├── AfIframeSandboxHost.tsx                                   # Cross-origin Sandbox Proxy (*.apps.aifina.ru) + <iframe sandbox="allow-scripts"> + SEP-1865 + 150ms resize debounce
│   ├── mfFirstPartyGuard.ts                                      # Module Federation 2.0 ТОЛЬКО для 1st-party configs/* -> ERR_MF_THIRD_PARTY_FORBIDDEN
│   └── __tests__/AfIframeSandboxHost.test.tsx
└── apps/aifina-client/
    ├── pubspec.yaml                                              # telosnex_inappwebview: ^1.0.5 (ЕДИНЫЙ плагин на 5 ОС; webview_cef ЗАПРЕЩЁН!)
    ├── lib/src/extensions/af_webview_sep1865_slot.dart           # AfWebViewSlot: CoreWebView2 / WKWebView / WPE 2.54.3+ / WebViewAssetLoader, 150ms debounce, focus-enter/exit, capability/mint
    └── test/af_webview_sep1865_slot_test.dart
```

### 1.2. Зафиксированные пины (`Spec v2/01 §4.1–§4.2` и `v2/07 §2`)

| Слой | Зафиксированный пин / Политика | Запрещённые альтернативы |
|---|---|---|
| **Flutter WebView (все 5 ОС)** | **`telosnex_inappwebview: ^1.0.5`** (Windows `CoreWebView2`, macOS/iOS `WKWebView` nonPersistent, Linux bundled WPE WebKit `2.54.3+` поверх `bwrap` или **fail-closed** при PARSEC, Android `WebViewAssetLoader`) | **`webview_cef`** (отключает sandbox / 150 МБ форк), `flutter_inappwebview 6.1.5` (нет Linux), `webview_windows 0.4.0` |
| **React 19 Web 3rd-party UI** | Cross-origin Sandbox Proxy на `https://*.apps.aifina.ru` + внутренний **`<iframe sandbox="allow-scripts">`** | `allow-same-origin` на 3rd-party `<iframe>`, `Access-Control-Allow-Origin: null` на `aifina-api`, `Module Federation 2.0` для `third_party_*` |
| **TUF верификация `.afpkg`** | **`tough >= 0.24.0`** (`ExpirationEnforcement::Safe`, `PureEdDSA Ed25519 + RFC 8785 JCS`, закрывает `CVE-2025-2885..2888`, `CVE-2026-6966..6968`) | Неподписанные `.afpkg`, облачный-only TUF без Air-Gap USB |
| **Lock-Free Kill-Switch** | **`arc-swap = "1.7"`** (`< 50 ns` проверка) + **`plg_module_epoch`** в `TenantTx` + `Wasmtime =51.0.1` `epoch_deadline_callback` | Опрос БД без in-memory кэша либо кэш без БД-фенсинга `plg_module_epoch` |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Полный JSON-RPC 2.0 протокол `af-app-bridge` (MCP Apps SEP-1865 `2026-01-26`)

Строго синхронизирован с нормативной схемой [`af-app-bridge-sep1865.schema.json`](../../../../examples/schemas/af-app-bridge-sep1865.schema.json): **ровно 6 запросов (`id` обязателен) + 8 уведомлений (`id` запрещён)**.

#### 6 запросов (`id: string(1..64) | integer >= 1` ОБЯЗАТЕЛЕН)

| # | Метод JSON-RPC 2.0 | Направление | Строгая схема `params` | Ответ `result` и правила безопасности |
|---|---|---|---|---|
| 1 | **`ui/initialize`** | View → Host | `{ protocolVersion: "2026-01-26", appInfo: { name, version }, appCapabilities }` | `{ protocolVersion: "2026-01-26", hostInfo, hostCapabilities, hostContext }` (OKLCH `styles.variables`, `styles.css.fonts`, `grantedScopes`, **0 `org_id` и 0 master JWT!**). Таймаут рукопожатия `<= 5 s`. |
| 2 | **`tools/call`** | View → Host | `{ name: "aifina.query" \| "aifina.command", arguments: object }` (**запрещены** `org_id`/`orgId`/`tenant_id`/`tenantId` → `-32602`) | Проверка `grantedScopes` + RLS сессии хоста (`org_id` строго с сервера). Для мутаций (`aifina.command`) обязателен `idempotencyKey`; для high-risk scopes (`*:post`, `*:pay`) — нативное модальное окно хоста вне iframe (с `500 ms` clickjacking guard). |
| 3 | **`ui/request-display-mode`** | View → Host | `{ mode: "inline" \| "fullscreen" \| "pip" }` | `{ mode }` (разрешённый хостом режим) |
| 4 | **`ui/open-link`** | View → Host | `{ url: string }` (`^https://[^\s]+$`, `maxLength: 2048`) | Открывается в системном браузере **только** по allowlist доменов или после явного подтверждения пользователя (запрещены `javascript:`, `data:`, `file:`, `http:`). |
| 5 | **`ui/resource-teardown`** | Host → View | `{ reason: "navigation" \| "USER_CLOSED" \| "PARKED_BY_KILL_SWITCH" \| "SESSION_EXPIRED" }` | `{}` (бюджет ответа `<= 200 ms`; при `PARKED_BY_KILL_SWITCH` + `SECURITY_REVOKED` хост немедленно уничтожает `<iframe>` / переводит WebView на `about:blank` без ожидания). |
| 6 | **`aifina/capability/mint`** | View → Host | `{ scopes: string[1..8]` (`^[a-z]+:[a-z_]+:(read\|write_draft)$`), `ttlSeconds: 15..300 }` | `{ capabilityToken: "af_cap_...", expiresAtEpochMs, grantedScopes }` — узкий непрозрачный токен (`af_cap_` + 256 бит CSPRNG); сервер хранит **только `sha256(token)`** с привязкой `(session_id, org_id, ext_id, release_sha256, plg_module_epoch.generation, jti)` и сверяет хэш constant-time. Анти-replay/forgery: `scopes ⊆ grantedScopes` сессии, `now < expiresAtEpochMs` по серверным часам, несовпадение `ext_id`/`generation` (любой `trip()` Kill-Switch) → `401 aifina.capability.revoked`; `write_draft` дополнительно требует уникальный `idempotencyKey` (повтор с иным отпечатком → `422`). Никогда не заменяет master JWT. |

#### 8 уведомлений (`id` ЗАПРЕЩЁН схемой!)

| # | Метод JSON-RPC 2.0 | Направление | Строгая схема `params` | Поведение |
|---|---|---|---|---|
| 1 | **`ui/notifications/initialized`** | View → Host | `{}` | Единственный сигнал, открывающий доставку `tool-input` / `tool-result` от хоста к View. Любой `tools/call` до него → `-32001`. |
| 2 | **`ui/notifications/tool-input`** | Host → View | `{ arguments: { screenId, docType, docId, mode } }` | Начальные данные документа (строго без `org_id` / JWT). |
| 3 | **`ui/notifications/tool-result`** | Host → View | `{ content, structuredContent, isError }` | Доставка результата вызова по стандарту SEP-1865. |
| 4 | **`ui/notifications/host-context-changed`** | Host → View | `Partial<HostContext>` | Живое обновление OKLCH-переменных, локали, `safeAreaInsets`, `containerDimensions` без перезагрузки View. |
| 5 | **`ui/notifications/size-changed`** | View → Host | `{ width: number, height: number }` | Хост применяет **`150 ms` trailing debounce** и зажимает высоту в `[minHeight, maxHeight]` слота (защита от layout thrashing). |
| 6 | **`aifina/notifications/selection-changed`** | Host → View | `{ docId, tablePart, selectedRowIds, focusedField, revision }` | Синхронизация выделения строк `AxDataGrid` / формы с виджетом. |
| 7 | **`aifina/notifications/focus-exit`** | View → Host | `{ direction: "forward" \| "backward" }` | Возврат клавиатурного фокуса `Tab` (`"forward"`) / `Shift+Tab` (`"backward"`) в `FocusScope` Flutter / focus ring React (`Zero Tab-Traps`). |
| 8 | **`aifina/notifications/focus-enter`** | Host → View | `{ target: "first" \| "last" }` | Фокусировка первого (`"first"`) или последнего (`"last"`) видимого tabbable-элемента внутри View. |

#### Жёсткие запреты протокола (проверяются до роутинга!)
- **`ui/message` → `-32601 Method not found`** (защита от инъекции пользовательских сообщений в чат/агентный поток).
- **`org_id`, `orgId`, `tenant_id`, `tenantId`** на любом уровне `params` или `params.arguments` → **`-32602 Invalid params`** + запись в аудит-лог безопасности.

### 2.2. Точные заголовки CSP / Permissions-Policy и React 19 `AfIframeSandboxHost.tsx`

```http
# 0. Хост https://app.aifina.ru (фрагмент CSP): пиннинг навигаций дочернего фрейма (CSP3 проверяет frame-src и для self-навигации iframe)
# Content-Security-Policy: ...; frame-src https://*.apps.aifina.ru; ...

# 1. Внешний Sandbox Proxy на изолированном бескуковом субдомене (https://<ext-hash>.apps.aifina.ru/proxy)
#    Хост встраивает его как <iframe sandbox="allow-scripts">, поэтому origin документа прокси ОПАКОВЫЙ ("null"):
#    пиннинг канала делается по event.source + event.origin === "null" + validated proxySrc, а НЕ по event.origin === proxyOrigin.
Content-Type: text/html; charset=utf-8
Content-Security-Policy: default-src 'none'; script-src 'nonce-${PROXY_NONCE}'; frame-src 'self' blob:; frame-ancestors https://app.aifina.ru; object-src 'none'; base-uri 'none'; form-action 'none'
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Resource-Policy: cross-origin
X-Content-Type-Options: nosniff
Referrer-Policy: no-referrer

# 2. Внутренний untrusted View iframe (apps/aifina-web) — ZERO direct I/O, ZERO allow-same-origin
Content-Type: text/html;profile=mcp-app; charset=utf-8
Content-Security-Policy: default-src 'none'; script-src 'nonce-${VIEW_NONCE}' 'sha256-${BUNDLE_SHA256}'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; media-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts
Permissions-Policy: accelerometer=(), autoplay=(), browsing-topics=(), camera=(), clipboard-read=(), clipboard-write=(), display-capture=(), geolocation=(), gyroscope=(), hid=(), local-fonts=(), magnetometer=(), microphone=(), midi=(), payment=(), publickey-credentials-get=(), screen-wake-lock=(), serial=(), usb=(), web-share=(), xr-spatial-tracking=()
X-Content-Type-Options: nosniff
Referrer-Policy: no-referrer

# 3. Запрет на сервере aifina-api (CORS middleware):
# НИКОГДА не отдавать `Access-Control-Allow-Origin: null` (opaque origin iframe'ов и data:-URL)!
```

```tsx
// apps/aifina-web/src/extensions/AfIframeSandboxHost.tsx
import React, { useEffect, useRef, useState } from "react";

const FORBIDDEN_BOUNDARY_KEYS = new Set(["org_id", "orgId", "tenant_id", "tenantId"]);
const ALLOWED_TOOL_NAMES = new Set(["aifina.query", "aifina.command"]);
const HTTPS_URL_RE = /^https:\/\/[^\s]+$/;
const SCOPE_RE = /^[a-z]+:[a-z_]+:(read|write_draft)$/;
const RESIZE_DEBOUNCE_MS = 150;
const TEARDOWN_BUDGET_MS = 200;
const MAX_PARAMS_DEPTH = 32; // structured clone допускает циклы/глубокие графы -> DoS рекурсии хоста
const IDEMPOTENCY_KEY_RE = /^[\x21-\x7E]{16,128}$/;

export type AfKillReason = "SECURITY_REVOKED" | "COMPAT_GATE" | "ADMIN_PARK";

export interface AfIframeSandboxHostProps {
  readonly extensionId: string;
  readonly proxyOrigin: string; // строго `https://<subdomain>.apps.aifina.ru`
  readonly proxySrc: string;
  readonly maxHeightPx?: number;
  readonly onToolCall: (name: "aifina.query" | "aifina.command", args: Record<string, unknown>) => Promise<unknown>;
  readonly onMintCapability: (scopes: string[], ttlSeconds: number) => Promise<{ capabilityToken: string; expiresAtEpochMs: number }>;
  readonly onOpenLink: (url: string) => Promise<void>;
  readonly onFocusExit: (direction: "forward" | "backward") => void;
  /** `undefined` = активен; иначе Kill-Switch сработал с указанной причиной (Барьер 4). */
  readonly killReason?: AfKillReason;
}

/** true = запрещённый ключ ИЛИ превышена глубина (fail-closed против циклических structured-clone графов). */
function containsForbiddenTenantKey(obj: unknown, depth = 0): boolean {
  if (depth > MAX_PARAMS_DEPTH) return true;
  if (obj === null || typeof obj !== "object") return false;
  if (Array.isArray(obj)) return obj.some((v) => containsForbiddenTenantKey(v, depth + 1));
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    if (FORBIDDEN_BOUNDARY_KEYS.has(k) || containsForbiddenTenantKey(v, depth + 1)) return true;
  }
  return false;
}

export const AfIframeSandboxHost: React.FC<AfIframeSandboxHostProps> = ({
  extensionId,
  proxyOrigin,
  proxySrc,
  maxHeightPx = 640,
  onToolCall,
  onMintCapability,
  onOpenLink,
  onFocusExit,
  killReason,
}) => {
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const initializedRef = useRef(false);
  const killedRef = useRef(false);
  const resizeTimerRef = useRef<number | null>(null);
  const [slotHeight, setSlotHeight] = useState<number>(360);
  const [mounted, setMounted] = useState<boolean>(true);

  // Строгая проверка домена прокси *.apps.aifina.ru и пиннинг proxySrc к тому же origin
  const parsedOrigin = new URL(proxyOrigin);
  if (
    parsedOrigin.protocol !== "https:" ||
    !parsedOrigin.hostname.endsWith(".apps.aifina.ru") ||
    parsedOrigin.origin !== proxyOrigin ||
    new URL(proxySrc).origin !== parsedOrigin.origin
  ) {
    throw new Error(`Invalid Sandbox Proxy origin/src: ${proxyOrigin} ${proxySrc}`);
  }

  // Opaque-origin iframe (sandbox без allow-same-origin) НЕЛЬЗЯ адресовать конкретным targetOrigin:
  // доставка только в contentWindow нашего фрейма, навигации которого запинены host CSP frame-src.
  const postToView = (message: unknown): void => {
    iframeRef.current?.contentWindow?.postMessage(message, "*");
  };

  useEffect(() => {
    if (killReason === undefined) return;
    // Барьер 4 Kill-Switch: iframe ещё смонтирован (mounted=true), поэтому teardown реально доставляется.
    killedRef.current = true;
    initializedRef.current = false;
    if (killReason === "SECURITY_REVOKED") {
      setMounted(false); // немедленное уничтожение без ожидания ответа View
      return;
    }
    postToView({
      jsonrpc: "2.0",
      id: `teardown-${Date.now()}`,
      method: "ui/resource-teardown",
      params: { reason: "PARKED_BY_KILL_SWITCH" },
    });
    const t = window.setTimeout(() => setMounted(false), TEARDOWN_BUDGET_MS);
    return () => window.clearTimeout(t);
  }, [killReason]);

  useEffect(() => {
    const postReply = (id: string | number, payload: { result?: unknown; error?: { code: number; message: string } }) => {
      if (killedRef.current) return; // 0 доставок результатов после Kill-Switch (в т.ч. после await)
      postToView({ jsonrpc: "2.0", id, ...payload });
    };

    const handleMessage = async (event: MessageEvent) => {
      // 1. Пиннинг канала: только наш contentWindow и только опаковый origin (sandbox сохранён)
      if (killedRef.current) return;
      if (event.source === null || event.source !== iframeRef.current?.contentWindow) return;
      if (event.origin !== "null") return; // конкретный origin => фрейм потерял sandbox => отказ

      let msg: { jsonrpc?: unknown; id?: unknown; method?: unknown; params?: unknown };
      try {
        msg = typeof event.data === "string" ? JSON.parse(event.data) : event.data;
      } catch {
        return; // битый JSON: молча отбрасываем (нет валидного id для -32700)
      }
      if (!msg || msg.jsonrpc !== "2.0" || typeof msg.method !== "string") return;
      if (msg.id !== undefined && msg.id !== null && typeof msg.id !== "string" && typeof msg.id !== "number") return;

      const hasId = msg.id !== undefined && msg.id !== null;
      const id = msg.id as string | number;
      const params = (msg.params ?? {}) as Record<string, unknown>;

      // 2. Жёсткий бан ui/message (-32601)
      if (msg.method === "ui/message") {
        if (hasId) postReply(id, { error: { code: -32601, message: "Method ui/message is disabled by security policy" } });
        return;
      }

      // 3. Жёсткий бан org_id / tenant_id (-32602)
      if (containsForbiddenTenantKey(params)) {
        if (hasId) postReply(id, { error: { code: -32602, message: "Forbidden tenant/org boundary parameter" } });
        return;
      }

      switch (msg.method) {
        case "ui/initialize": {
          if (!hasId) return;
          postReply(id, {
            result: {
              protocolVersion: "2026-01-26",
              hostInfo: { name: "aifina-web", version: "2.0.0" },
              hostCapabilities: { openLinks: {}, serverTools: { listChanged: false }, sandbox: { cspEnforced: true } },
              hostContext: { theme: "light", displayMode: "inline", availableDisplayModes: ["inline", "fullscreen"] },
            },
          });
          return;
        }
        case "ui/notifications/initialized": {
          if (hasId) return;
          initializedRef.current = true;
          return;
        }
        case "ui/notifications/size-changed": {
          if (hasId) return;
          const nextH = Number(params.height);
          if (!Number.isFinite(nextH) || nextH < 64) return;
          if (resizeTimerRef.current !== null) window.clearTimeout(resizeTimerRef.current);
          resizeTimerRef.current = window.setTimeout(() => {
            setSlotHeight(Math.min(Math.round(nextH), maxHeightPx));
          }, RESIZE_DEBOUNCE_MS);
          return;
        }
        case "aifina/notifications/focus-exit": {
          if (hasId) return;
          if (params.direction === "forward" || params.direction === "backward") {
            onFocusExit(params.direction);
          }
          return;
        }
        case "tools/call": {
          if (!hasId) return;
          if (!initializedRef.current) {
            postReply(id, { error: { code: -32001, message: "Bridge not initialized" } });
            return;
          }
          const toolName = String(params.name ?? "");
          if (!ALLOWED_TOOL_NAMES.has(toolName)) {
            // Схема: params.name вне enum -> Invalid params (метод tools/call существует)
            postReply(id, { error: { code: -32602, message: `Tool not allowed: ${toolName}` } });
            return;
          }
          const args = (params.arguments ?? {}) as Record<string, unknown>;
          if (containsForbiddenTenantKey(args)) {
            postReply(id, { error: { code: -32602, message: "Forbidden tenant/org parameter in arguments" } });
            return;
          }
          if (
            toolName === "aifina.command" &&
            (typeof args.idempotencyKey !== "string" || !IDEMPOTENCY_KEY_RE.test(args.idempotencyKey))
          ) {
            postReply(id, { error: { code: -32602, message: "aifina.command requires idempotencyKey ^[\\x21-\\x7E]{16,128}$" } });
            return;
          }
          try {
            const result = await onToolCall(toolName as "aifina.query" | "aifina.command", args);
            postReply(id, { result });
          } catch (e) {
            postReply(id, { error: { code: -32003, message: e instanceof Error ? e.message : "Tool call denied" } });
          }
          return;
        }
        case "aifina/capability/mint": {
          if (!hasId) return;
          if (!initializedRef.current) {
            postReply(id, { error: { code: -32001, message: "Bridge not initialized" } });
            return;
          }
          const scopes = Array.isArray(params.scopes) ? (params.scopes as string[]) : [];
          const ttl = Number(params.ttlSeconds);
          if (
            scopes.length < 1 ||
            scopes.length > 8 ||
            !scopes.every((s) => typeof s === "string" && SCOPE_RE.test(s)) ||
            !Number.isInteger(ttl) ||
            ttl < 15 ||
            ttl > 300
          ) {
            postReply(id, { error: { code: -32602, message: "Invalid capability scopes or ttlSeconds (15..300)" } });
            return;
          }
          try {
            const minted = await onMintCapability(scopes, ttl);
            postReply(id, { result: minted });
          } catch (e) {
            postReply(id, { error: { code: -32003, message: e instanceof Error ? e.message : "Capability mint denied" } });
          }
          return;
        }
        case "ui/open-link": {
          if (!hasId) return;
          if (!initializedRef.current) {
            postReply(id, { error: { code: -32001, message: "Bridge not initialized" } });
            return;
          }
          const url = String(params.url ?? "");
          if (!HTTPS_URL_RE.test(url) || url.length > 2048) {
            postReply(id, { error: { code: -32602, message: "Only https:// URLs <= 2048 chars are permitted" } });
            return;
          }
          try {
            await onOpenLink(url);
            postReply(id, { result: {} });
          } catch (e) {
            postReply(id, { error: { code: -32003, message: e instanceof Error ? e.message : "Link denied" } });
          }
          return;
        }
        default: {
          if (hasId) postReply(id, { error: { code: -32601, message: `Unknown method: ${String(msg.method)}` } });
        }
      }
    };

    window.addEventListener("message", handleMessage);
    return () => {
      window.removeEventListener("message", handleMessage);
      if (resizeTimerRef.current !== null) window.clearTimeout(resizeTimerRef.current);
    };
  }, [maxHeightPx, onFocusExit, onMintCapability, onOpenLink, onToolCall]);

  if (!mounted) return null;

  return (
    <div style={{ overflow: "hidden", isolation: "isolate", contain: "strict", height: `${slotHeight}px` }}>
      {/* КРИТИЧНО: строго sandbox="allow-scripts" (opaque origin, без доступа к parent DOM / cookies / popups / top-navigation) */}
      <iframe
        ref={iframeRef}
        title={`aifina-ext-${extensionId}`}
        src={proxySrc}
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        style={{ width: "100%", height: "100%", border: 0 }}
      />
    </div>
  );
};
```

```ts
// apps/aifina-web/src/extensions/mfFirstPartyGuard.ts
const FIRST_PARTY_REMOTE_ALLOWLIST = new Set([
  "configs/trade",
  "configs/marketplaces",
  "configs/payroll",
  "configs/construction",
  "configs/holding",
]);

export function assertFirstPartyModuleFederation(tier: "first_party" | "third_party", moduleKey: string): void {
  if (tier !== "first_party" || !FIRST_PARTY_REMOTE_ALLOWLIST.has(moduleKey)) {
    throw new Error(`ERR_MF_THIRD_PARTY_FORBIDDEN: Module Federation 2.0 is restricted to 1st-party configs/* (got ${tier}:${moduleKey})`);
  }
}
```

### 2.3. Flutter Native `AfWebViewSlot` (`telosnex_inappwebview: ^1.0.5`)

```dart
// apps/aifina-client/lib/src/extensions/af_webview_sep1865_slot.dart
import 'dart:async';
import 'dart:convert';
import 'dart:io' show Platform;
import 'package:flutter/widgets.dart';
import 'package:telosnex_inappwebview/telosnex_inappwebview.dart';

const Duration kResizeDebounce = Duration(milliseconds: 150);
const Set<String> kForbiddenBoundaryKeys = {'org_id', 'orgId', 'tenant_id', 'tenantId'};

/// Неизменяемый Focus Sentinel, инжектируемый на стадии AT_DOCUMENT_START:
/// гарантирует Zero Tab-Traps (focus-exit: "forward" | "backward", focus-enter: "first" | "last").
const String kFocusSentinelUserScript = r'''
(() => {
  const SEL = 'a[href],button:not(:disabled),input:not(:disabled):not([type="hidden"]),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex="-1"])';
  const visible = () => Array.from(document.querySelectorAll(SEL)).filter((el) => {
    const s = getComputedStyle(el);
    return s.display !== 'none' && s.visibility !== 'hidden' && el.getClientRects().length > 0;
  });
  const send = (msg) => window.flutter_inappwebview?.callHandler('afAppBridge', JSON.stringify(msg));
  window.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab' || e.altKey || e.ctrlKey || e.metaKey) return;
    const list = visible();
    if (list.length === 0) {
      e.preventDefault();
      send({ jsonrpc: '2.0', method: 'aifina/notifications/focus-exit', params: { direction: e.shiftKey ? 'backward' : 'forward' } });
      return;
    }
    const first = list[0], last = list[list.length - 1], active = document.activeElement;
    if (!e.shiftKey && active === last) {
      e.preventDefault(); active?.blur?.();
      send({ jsonrpc: '2.0', method: 'aifina/notifications/focus-exit', params: { direction: 'forward' } });
    } else if (e.shiftKey && (active === first || active === document.body || active === document.documentElement)) {
      e.preventDefault(); active?.blur?.();
      send({ jsonrpc: '2.0', method: 'aifina/notifications/focus-exit', params: { direction: 'backward' } });
    }
  }, true);
  window.__afFocusEnter = (target) => {
    const list = visible();
    const el = target === 'last' ? list[list.length - 1] : list[0];
    (el || document.body)?.focus();
  };
  // Host -> View доставка запросов/уведомлений (ui/resource-teardown, tool-input, focus-enter ...)
  window.__afBridgeDeliver = (msg) => window.dispatchEvent(new MessageEvent('message', { data: msg }));
})();
''';

class AfWebViewBridgeValidator {
  static bool hasForbiddenTenantKey(Object? node) {
    if (node is Map) {
      for (final entry in node.entries) {
        if (kForbiddenBoundaryKeys.contains(entry.key.toString())) return true;
        if (hasForbiddenTenantKey(entry.value)) return true;
      }
    } else if (node is List) {
      return node.any(hasForbiddenTenantKey);
    }
    return false;
  }

  /// Проверяет доступность 3rd-party WebView-слота на текущей ОС:
  /// - iOS App Store: витрина RegHub отключена (Apple 2.5.2 / 4.7), разрешены только corporateTenantConfig.
  /// - Linux Astra PARSEC: если `userns == 0` и нет доверенного SUID `/usr/bin/bwrap` -> FAIL-CLOSED!
  static bool canMountSlot({
    required bool isThirdPartyMarketplace,
    required bool linuxBwrapSandboxAvailable,
  }) {
    if (Platform.isIOS && isThirdPartyMarketplace) return false;
    if (Platform.isLinux && !linuxBwrapSandboxAvailable) return false; // Fail-closed на PARSEC!
    return true;
  }
}

/// Контроллер энергосбережения WebView2 на Windows:
/// СТРОГИЙ ЗАПРЕТ смешивать TrySuspendAsync() и ручной MemoryUsageTargetLevel.Low (Microsoft docs)!
enum WindowsWebViewPowerState { activeVisible, windowMinimizedLowMem, slotHiddenSuspended }

class AfWebViewSlotController {
  AfWebViewSlotController({
    required this.expectedOrigin,
    required this.onResizeApplied,
    required this.onFocusExit,
    required this.onCapabilityMint,
    required this.onToolCall,
  });

  /// Единственный допустимый origin моста: `aifina-ext://<ext-hash>` (Win/macOS/Linux/iOS)
  /// или `https://aifina-ext.invalid` (Android `WebViewAssetLoader`).
  final String expectedOrigin;
  final void Function(double clampedHeight) onResizeApplied;
  final void Function(String direction) onFocusExit;
  final Future<Map<String, dynamic>> Function(List<String> scopes, int ttlSeconds) onCapabilityMint;
  final Future<Object?> Function(String name, Map<String, dynamic> arguments) onToolCall;

  Timer? _resizeDebounce;
  bool _initialized = false;
  bool _killed = false;
  WindowsWebViewPowerState _winPowerState = WindowsWebViewPowerState.activeVisible;
  InAppWebViewController? _controller;

  void attach(InAppWebViewController controller) => _controller = controller;

  Future<void> dispatchFocusEnter({bool fromEnd = false}) async {
    final target = fromEnd ? 'last' : 'first';
    await _controller?.evaluateJavascript(source: "window.__afFocusEnter?.('$target');");
  }

  /// Вызывается из `addJavaScriptHandler(handlerName: 'afAppBridge', ...)` с данными вызова
  /// (`JavaScriptHandlerFunctionData.origin` / `.isMainFrame`): иначе любой вложенный фрейм или
  /// сторонняя страница после навигации получит доступ к мосту. Навигации вне `expectedOrigin`
  /// дополнительно отменяются в `shouldOverrideUrlLoading` (`NavigationActionPolicy.CANCEL`),
  /// а `kFocusSentinelUserScript` инжектируется с `forMainFrameOnly: true`.
  Future<Map<String, dynamic>?> handleIncomingRpc(
    String rawJson, {
    required String origin,
    required bool isMainFrame,
    double maxHeight = 640,
  }) async {
    if (_killed || !isMainFrame || origin != expectedOrigin) return null;
    final Object? decoded;
    try {
      decoded = jsonDecode(rawJson);
    } on FormatException {
      return null;
    }
    if (decoded is! Map<String, dynamic> || decoded['jsonrpc'] != '2.0') return null;
    final method = decoded['method'];
    if (method is! String) return null;
    final id = decoded['id'];
    if (id != null && id is! String && id is! int) return null;
    final params = (decoded['params'] is Map<String, dynamic>)
        ? decoded['params'] as Map<String, dynamic>
        : const <String, dynamic>{};

    if (method == 'ui/message') {
      return id == null ? null : _rpcErr(id, -32601, 'Method ui/message is forbidden');
    }
    if (AfWebViewBridgeValidator.hasForbiddenTenantKey(params)) {
      return id == null ? null : _rpcErr(id, -32602, 'Forbidden org_id/tenant_id in client params');
    }

    switch (method) {
      case 'ui/initialize':
        if (id == null) return null;
        return {
          'jsonrpc': '2.0',
          'id': id,
          'result': {
            'protocolVersion': '2026-01-26',
            'hostInfo': {'name': 'aifina-client', 'version': '2.0.0'},
            'hostCapabilities': {'openLinks': {}, 'serverTools': {'listChanged': false}, 'sandbox': {'cspEnforced': true}},
          },
        };
      case 'ui/notifications/initialized':
        if (id != null) return null; // уведомление: id запрещён схемой
        _initialized = true;
        return null;
      case 'ui/notifications/size-changed':
        final rawH = params['height'];
        final h = rawH is num ? rawH.toDouble() : null;
        if (h != null && h >= 64) {
          _resizeDebounce?.cancel();
          _resizeDebounce = Timer(kResizeDebounce, () {
            onResizeApplied(h > maxHeight ? maxHeight : h);
          });
        }
        return null;
      case 'aifina/notifications/focus-exit':
        final dir = params['direction'];
        if (dir == 'forward' || dir == 'backward') onFocusExit(dir as String);
        return null;
      case 'tools/call':
        if (id == null) return null;
        if (!_initialized) return _rpcErr(id, -32001, 'Bridge not initialized');
        final name = params['name'];
        final args = params['arguments'];
        if (name != 'aifina.query' && name != 'aifina.command') {
          return _rpcErr(id, -32602, 'Tool not allowed: $name');
        }
        if (args is! Map<String, dynamic> || AfWebViewBridgeValidator.hasForbiddenTenantKey(args)) {
          return _rpcErr(id, -32602, 'Invalid or forbidden tool arguments');
        }
        final idem = args['idempotencyKey'];
        if (name == 'aifina.command' &&
            (idem is! String || !RegExp(r'^[\x21-\x7E]{16,128}$').hasMatch(idem))) {
          return _rpcErr(id, -32602, 'aifina.command requires idempotencyKey');
        }
        try {
          final result = await onToolCall(name as String, args);
          return _killed ? null : {'jsonrpc': '2.0', 'id': id, 'result': result};
        } on Object catch (e) {
          return _killed ? null : _rpcErr(id, -32003, 'Tool call denied: $e');
        }
      case 'aifina/capability/mint':
        if (id == null || !_initialized) return id == null ? null : _rpcErr(id, -32001, 'Not initialized');
        final scopes = (params['scopes'] as List?)?.whereType<String>().toList() ?? const [];
        final ttl = params['ttlSeconds'];
        final scopeRe = RegExp(r'^[a-z]+:[a-z_]+:(read|write_draft)$');
        if (scopes.isEmpty || scopes.length > 8 || !scopes.every(scopeRe.hasMatch) || ttl is! int || ttl < 15 || ttl > 300) {
          return _rpcErr(id, -32602, 'Invalid capability scopes or ttlSeconds');
        }
        final minted = await onCapabilityMint(scopes, ttl);
        return _killed ? null : {'jsonrpc': '2.0', 'id': id, 'result': minted};
      default:
        return id == null ? null : _rpcErr(id, -32601, 'Unknown method: $method');
    }
  }

  /// Windows WebView2: скрытие слота -> about:blank -> TrySuspendAsync() (БЕЗ ручного setMemoryUsageTargetLevel!).
  Future<void> suspendHiddenSlotWindows() async {
    if (!Platform.isWindows || _winPowerState == WindowsWebViewPowerState.slotHiddenSuspended) return;
    await _controller?.loadUrl(urlRequest: URLRequest(url: WebUri('about:blank')));
    _winPowerState = WindowsWebViewPowerState.slotHiddenSuspended;
  }

  /// Windows WebView2: свёрнутое окно с открытым слотом -> MemoryUsageTargetLevel.LOW (БЕЗ TrySuspendAsync()!).
  Future<void> setWindowMinimizedLowMemoryWindows() async {
    if (!Platform.isWindows || _winPowerState != WindowsWebViewPowerState.activeVisible) return;
    await _controller?.setMemoryUsageTargetLevel(level: MemoryUsageTargetLevel.LOW);
    _winPowerState = WindowsWebViewPowerState.windowMinimizedLowMem;
  }

  /// Барьер 4: `securityRevoked == true` -> немедленный `about:blank` без ожидания View;
  /// иначе `ui/resource-teardown` + бюджет `200 ms`, затем `about:blank`. После вызова мост мёртв.
  Future<void> teardownOnKillSwitch({required bool securityRevoked}) async {
    _killed = true;
    _initialized = false;
    _resizeDebounce?.cancel();
    if (!securityRevoked) {
      final msg = jsonEncode({
        'jsonrpc': '2.0',
        'id': 'teardown-${DateTime.now().millisecondsSinceEpoch}',
        'method': 'ui/resource-teardown',
        'params': {'reason': 'PARKED_BY_KILL_SWITCH'},
      });
      await _controller?.evaluateJavascript(source: 'window.__afBridgeDeliver?.($msg);');
      await Future<void>.delayed(const Duration(milliseconds: 200));
    }
    await _controller?.loadUrl(urlRequest: URLRequest(url: WebUri('about:blank')));
  }

  void dispose() => _resizeDebounce?.cancel();

  Map<String, dynamic> _rpcErr(Object id, int code, String message) => {
        'jsonrpc': '2.0',
        'id': id,
        'error': {'code': code, 'message': message},
      };
}
```

### 2.4. 4-барьерный Kill-Switch `RegHub` (`< 5 ms`), БД-фенсинг `plg_module_epoch`, `work_step_log` и Apps 2B (`Standard Webhooks` + `CircuitBreaker`)

#### SQL DDL (`crates/aifina-reghub/src/schema.rs` — PG 19 `FORCE RLS` + эквивалент SQLite `STRICT`)

```sql
-- 1. Реестр релизов RegHub с жёстким CHECK против third-party Module Federation 2.0
CREATE TABLE reghub_package_release (
    release_id        TEXT COLLATE "C" PRIMARY KEY,   -- ext_01J...
    package_id        TEXT COLLATE "C" NOT NULL,
    version           TEXT NOT NULL,
    tier              TEXT NOT NULL CHECK (tier IN ('first_party', 'third_party')),
    sandbox_kind      TEXT NOT NULL CHECK (sandbox_kind IN ('third_party_wasm', 'third_party_isolated_proc')),
    ui_isolation_mode TEXT NOT NULL CHECK (ui_isolation_mode IN ('managed_forms_v2', 'sep1865_iframe_webview', 'first_party_mf2')),
    status            TEXT NOT NULL CHECK (status IN ('SUBMITTED', 'STAGE_A_PASSED', 'PUBLISHED', 'SECURITY_REVOKED')),
    afpkg_sha256      TEXT NOT NULL,
    created_at_ms     BIGINT NOT NULL,
    CONSTRAINT chk_mf2_first_party_only CHECK (tier = 'first_party' OR ui_isolation_mode <> 'first_party_mf2')
);

-- 2. Барьер 2: авторитетная таблица эпох плагинов (закрывает <= 1s окно репликации кэша, INV-KS-FENCE)
CREATE TABLE plg_module_epoch (
    module_id     TEXT COLLATE "C" PRIMARY KEY,
    generation    BIGINT NOT NULL DEFAULT 1,
    state         TEXT NOT NULL CHECK (state IN ('ACTIVE', 'PARKED', 'SECURITY_REVOKED')),
    reason        TEXT NOT NULL CHECK (reason IN ('NONE', 'SECURITY_REVOKED', 'COMPAT_GATE', 'ADMIN_PARK')),
    updated_at_ms BIGINT NOT NULL
);

-- 3. Барьер 4: журнал намерений внешних эффектов (PARKED_BY_KILL_SWITCH vs PARKED_IN_DOUBT — 0 двойных платежей!)
CREATE TABLE work_step_log (
    job_id                      TEXT COLLATE "C" NOT NULL,
    step_no                     INTEGER NOT NULL,
    org_id                      TEXT COLLATE "C" NOT NULL,
    module_id                   TEXT COLLATE "C" NOT NULL,
    outbound_idem_key           TEXT NOT NULL,
    payload_origin_release_sha  TEXT NOT NULL,
    state                       TEXT NOT NULL CHECK (state IN ('PREPARED', 'SENT', 'ACKED', 'PARKED_BY_KILL_SWITCH', 'PARKED_IN_DOUBT')),
    attempt_count               INTEGER NOT NULL DEFAULT 0,
    updated_at_ms               BIGINT NOT NULL,
    PRIMARY KEY (job_id, step_no),
    UNIQUE (org_id, outbound_idem_key)
);
```

#### Координатор 4-барьерного Kill-Switch, `Standard Webhooks` и `Apps2bCircuitBreaker` (`crates/aifina-reghub/src/killswitch.rs`)

```rust
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillReason {
    SecurityRevoked, // retryable = false; Barrier 3 HardRevoked <= 2 ms + SIGKILL bwrap + immediate UI destroy
    CompatGate,      // retryable = true; graceful drain <= 15 ms (0 aborted TenantTx)
    AdminPark,       // retryable = true; graceful drain <= 15 ms (0 aborted TenantTx)
}

impl KillReason {
    pub const fn is_retryable(self) -> bool {
        !matches!(self, Self::SecurityRevoked)
    }
}

#[derive(Debug, Clone)]
pub enum PluginSlotState {
    Active {
        generation: u64,
        artifact_sha256: [u8; 32],
        /// `0 = Active`, `1 = Draining`, `2 = HardRevoked` (разделяется с Wasmtime HostStoreState)
        runtime_flag: Arc<AtomicU8>,
        in_flight: Arc<AtomicU32>,
    },
    /// `runtime_flag`/`in_flight` СОХРАНЯЮТСЯ: иначе дренаж невозможен, а эскалация
    /// `ADMIN_PARK -> SECURITY_REVOKED` не сможет выставить `HardRevoked` дорабатывающим вызовам.
    ParkedByKillSwitch {
        generation: u64,
        reason: KillReason,
        runtime_flag: Arc<AtomicU8>,
        in_flight: Arc<AtomicU32>,
    },
}

pub const FLAG_ACTIVE: u8 = 0;
pub const FLAG_DRAINING: u8 = 1;
pub const FLAG_HARD_REVOKED: u8 = 2;

/// Результат `trip()`: `generation` пишется в `plg_module_epoch` (см. ниже), `in_flight` — для дренажа.
#[derive(Debug, Clone)]
pub struct TripOutcome {
    pub generation: u64,
    pub effective_reason: KillReason,
    pub in_flight: Arc<AtomicU32>,
}

pub struct InFlightGuard {
    counter: Arc<AtomicU32>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
pub struct PluginEpochSnapshot {
    pub global_epoch: u64,
    pub slots: HashMap<String, PluginSlotState>, // key: module_id
}

pub struct FourBarrierKillSwitchCoordinator {
    epoch_seq: AtomicU64,
    snapshot: ArcSwap<PluginEpochSnapshot>,
}

impl FourBarrierKillSwitchCoordinator {
    pub fn new(initial: HashMap<String, PluginSlotState>) -> Self {
        Self {
            epoch_seq: AtomicU64::new(1),
            snapshot: ArcSwap::from_pointee(PluginEpochSnapshot {
                global_epoch: 1,
                slots: initial,
            }),
        }
    }

    /// Барьер 1 (< 50 ns lock-free): проверяется в `aifina-api` СТРОГО ПОСЛЕ `IdempotencyReplayProbe`!
    /// Для `ADMIN_PARK`/`COMPAT_GATE` уже идущие транзакции докатываются по `InFlightGuard`.
    /// Паттерн Деккера (`fetch_add(in_flight) -> load(flag)` vs `store(flag) -> load(in_flight)` в дренаже)
    /// КОРРЕКТЕН ТОЛЬКО при `SeqCst` на обеих сторонах: при `AcqRel/Acquire` оба потока могут
    /// не увидеть друг друга (вызов стартует, а дренаж видит `in_flight == 0`) => частичный хук.
    pub fn acquire_in_flight(&self, module_id: &str) -> Result<(InFlightGuard, Arc<AtomicU8>, u64), KillReason> {
        let snap = self.snapshot.load();
        match snap.slots.get(module_id) {
            Some(PluginSlotState::Active {
                generation,
                runtime_flag,
                in_flight,
                ..
            }) => {
                in_flight.fetch_add(1, Ordering::SeqCst);
                let guard = InFlightGuard {
                    counter: Arc::clone(in_flight),
                };
                match runtime_flag.load(Ordering::SeqCst) {
                    FLAG_ACTIVE => Ok((guard, Arc::clone(runtime_flag), *generation)),
                    // guard дропается -> in_flight--; SECURITY_REVOKED обязан оставаться non-retryable!
                    FLAG_HARD_REVOKED => Err(KillReason::SecurityRevoked),
                    _ => Err(match self.snapshot.load().slots.get(module_id) {
                        Some(PluginSlotState::ParkedByKillSwitch { reason, .. }) => *reason,
                        _ => KillReason::AdminPark,
                    }),
                }
            }
            Some(PluginSlotState::ParkedByKillSwitch { reason, .. }) => Err(*reason),
            None => Err(KillReason::AdminPark),
        }
    }

    /// Атомарное срабатывание Kill-Switch (`< 5 ms` локально, `<= 1 s` по кластеру под защитой БД-фенсинга).
    /// `generation` слота = ПО-МОДУЛЬНАЯ `plg_module_epoch.generation` (именно её читает GUC `axioma.module_epochs`),
    /// а НЕ глобальный `epoch_seq`. Причина никогда не понижается (`SECURITY_REVOKED` липкий).
    pub fn trip(&self, module_id: &str, reason: KillReason) -> Option<TripOutcome> {
        let new_epoch = self.epoch_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mut outcome: Option<TripOutcome> = None;
        self.snapshot.rcu(|old| {
            let (generation, prev_reason, runtime_flag, in_flight) = match old.slots.get(module_id) {
                Some(PluginSlotState::Active { generation, runtime_flag, in_flight, .. }) => {
                    (*generation, None, Arc::clone(runtime_flag), Arc::clone(in_flight))
                }
                Some(PluginSlotState::ParkedByKillSwitch { generation, reason, runtime_flag, in_flight }) => {
                    (*generation, Some(*reason), Arc::clone(runtime_flag), Arc::clone(in_flight))
                }
                None => {
                    outcome = None;
                    return Arc::clone(old);
                }
            };
            let effective_reason = if reason == KillReason::SecurityRevoked
                || prev_reason == Some(KillReason::SecurityRevoked)
            {
                KillReason::SecurityRevoked
            } else {
                reason
            };
            let next_generation = generation + 1;
            let mut next = old.slots.clone();
            next.insert(
                module_id.to_owned(),
                PluginSlotState::ParkedByKillSwitch {
                    generation: next_generation,
                    reason: effective_reason,
                    runtime_flag,
                    in_flight: Arc::clone(&in_flight),
                },
            );
            outcome = Some(TripOutcome { generation: next_generation, effective_reason, in_flight });
            Arc::new(PluginEpochSnapshot {
                global_epoch: old.global_epoch.max(new_epoch), // монотонно при гонке trip() разных модулей
                slots: next,
            })
        });
        // Барьер 3: fetch_max — идемпотентно и без понижения HardRevoked(2) -> Draining(1).
        if let Some(out) = &outcome {
            if let Some(PluginSlotState::ParkedByKillSwitch { runtime_flag, .. }) = self.snapshot.load().slots.get(module_id) {
                let flag_val = if out.effective_reason == KillReason::SecurityRevoked { FLAG_HARD_REVOKED } else { FLAG_DRAINING };
                runtime_flag.fetch_max(flag_val, Ordering::SeqCst);
            }
        }
        outcome
    }

    /// Дренаж Барьера 2 (`<= 15 ms` для `ADMIN_PARK`/`COMPAT_GATE`): `true`, когда все `InFlightGuard` отпущены.
    pub fn is_drained(outcome: &TripOutcome) -> bool {
        outcome.in_flight.load(Ordering::SeqCst) == 0
    }
}

// Порядок синхронизации RAM <-> БД (fail-closed, идемпотентно по кластеру):
// 1) `trip()` в RAM (Барьеры 1 и 3 закрыты сразу); 2) отдельная транзакция
//    PG:     UPDATE plg_module_epoch SET generation = GREATEST(generation, $2), state = $3, reason = $4, updated_at_ms = $5
//            WHERE module_id = $1 RETURNING generation
//    SQLite: ... SET generation = max(generation, ?2) ... RETURNING generation
//    (узлы, получившие один и тот же TUF-отзыв, сходятся к одной generation; `state` для SECURITY_REVOKED не понижается);
// 3) если RETURNING generation > RAM generation — принять БД-значение в снимок; при ошибке БД снимок НИКОГДА
//    не откатывается в Active (ретрай записи), а расхождение крыто триггерами `plg_*` на других узлах.

/// Apps 2B Standard Webhooks (`webhook-id`, `webhook-timestamp`, `webhook-signature` v1,<b64>)
/// с бесшовной ротацией секретов (список активных ключей) и окном анти-replay 300 с.
pub fn sign_standard_webhook(
    webhook_id: &str,
    timestamp_sec: i64,
    payload_jcs: &[u8],
    secret_bytes: &[u8],
) -> Result<String, &'static str> {
    let mut mac = HmacSha256::new_from_slice(secret_bytes).map_err(|_| "invalid webhook secret")?;
    mac.update(webhook_id.as_bytes());
    mac.update(b".");
    mac.update(timestamp_sec.to_string().as_bytes());
    mac.update(b".");
    mac.update(payload_jcs);
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    Ok(format!("v1,{sig_b64}"))
}

pub fn verify_standard_webhook(
    webhook_id: &str,
    timestamp_sec: i64,
    now_sec: i64,
    payload_jcs: &[u8],
    signature_header: &str,
    active_secrets: &[&[u8]],
) -> bool {
    if now_sec.abs_diff(timestamp_sec) > 300 {
        return false; // abs_diff: 0 паники/wrap на атакующем `webhook-timestamp = i64::MIN`
    }
    for secret in active_secrets {
        if let Ok(expected) = sign_standard_webhook(webhook_id, timestamp_sec, payload_jcs, secret) {
            for candidate in signature_header.split_whitespace() {
                if candidate.as_bytes().ct_eq(expected.as_bytes()).into() {
                    return true;
                }
            }
        }
    }
    false
}

/// Apps 2B Per-App Circuit Breaker для дотранзакционных синхронных хуков `pre_enrich` (таймаут <= 3 s).
/// Норматив (`Spec v2/03 §3.2`): размыкание при >= 35% ошибок и >= 100 событий за 5 мин; cooldown = 2 мин.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    Closed,
    Open { opened_at: Instant },
    HalfOpen,
}

pub struct Apps2bCircuitBreaker {
    window: VecDeque<(Instant, bool)>, // (timestamp, is_error)
    state: BreakerState,
    window_dur: Duration,
    cooldown_dur: Duration,
    min_samples: usize,
    error_pct_threshold: usize,
}

impl Default for Apps2bCircuitBreaker {
    fn default() -> Self {
        Self::new() // clippy::new_without_default при -D warnings
    }
}

impl Apps2bCircuitBreaker {
    pub fn new() -> Self {
        Self {
            window: VecDeque::with_capacity(256),
            state: BreakerState::Closed,
            window_dur: Duration::from_secs(300),  // 5 минут
            cooldown_dur: Duration::from_secs(120), // 2 минуты
            min_samples: 100,
            error_pct_threshold: 35,
        }
    }

    pub fn allow_request(&mut self, now: Instant) -> bool {
        match self.state {
            BreakerState::Closed => true,
            BreakerState::Open { opened_at } => {
                if now.duration_since(opened_at) >= self.cooldown_dur {
                    self.state = BreakerState::HalfOpen;
                    true
                } else {
                    false
                }
            }
            BreakerState::HalfOpen => true,
        }
    }

    pub fn record_outcome(&mut self, now: Instant, is_error: bool) -> BreakerState {
        while let Some((ts, _)) = self.window.front() {
            if now.duration_since(*ts) > self.window_dur {
                self.window.pop_front();
            } else {
                break;
            }
        }
        self.window.push_back((now, is_error));

        match self.state {
            BreakerState::HalfOpen => {
                self.state = if is_error {
                    BreakerState::Open { opened_at: now }
                } else {
                    self.window.clear();
                    BreakerState::Closed
                };
            }
            BreakerState::Closed => {
                let total = self.window.len();
                if total >= self.min_samples {
                    let errors = self.window.iter().filter(|(_, err)| *err).count();
                    // Целочисленная арифметика без float: errors * 100 >= total * 35
                    if errors.saturating_mul(100) >= total.saturating_mul(self.error_pct_threshold) {
                        self.state = BreakerState::Open { opened_at: now };
                    }
                }
            }
            BreakerState::Open { .. } => {}
        }
        self.state
    }
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Матрица 4 барьеров Kill-Switch (`< 5 ms` SLA) и порядок в 9-барьерном конвейере

| Барьер | Точка контроля | `ADMIN_PARK` / `COMPAT_GATE` (`retryable: true`) | `SECURITY_REVOKED` (`retryable: false`) |
|---|---|---|---|
| **1. Ingress (`< 5 ms` push / `< 50 ns` check)** | `aifina-api` (**строго ПОСЛЕ `IdempotencyReplayProbe`!**) + `rmcp` `POST /mcp/v1` | Новые (не-replay) запросы → `503 aifina.plugin.incompatible_or_parked` + `Retry-After`; исключение тулов из `tools/list`; завершённые `cmd_receipt` отдают replay! | Мгновенный `503` без `Retry-After`; исключение тулов из `tools/list` |
| **2. `TenantTx` + `InFlightGuard`** | Пролог `TenantTx` (`plg_module_epoch.generation` vs GUC `axioma.module_epochs` + триггеры `plg_*`) | Активные `TenantTx` дренируются через `InFlightGuard` (`<= 15 ms`, **`0` оборванных транзакций**); новые `TenantTx` видят новую `generation` и блокируются | Не ждёт дренажа — передаёт управление Барьеру 3; БД-триггер `plg_*` закрывает окно репликации кэша `<= 1 s` |
| **3. Песочницы (`<= 2 ms`)** | `Wasmtime` `epoch_deadline_callback` + `aifina-parser-sandbox` `bwrap` | Не прерывает идущий вызов (даёт доработать `<= 15 ms`) | `HardRevoked` → `Trap::Interrupt` (`<= 2 ms`) + `ROLLBACK TO SAVEPOINT sp_module_hook` + полный `ROLLBACK` команды (`INV-KS-NO-PARTIAL-HOOK`); `SIGKILL` группе `bwrap` |
| **4. Persistence, Outbox & UI Teardown** | `work_step_log` (`effect_intent`), `outbox_events`, `.cwasm`, `af-app-bridge` | После `in_flight == 0`: неначатые задачи → `PARKED_BY_KILL_SWITCH` (`attempt_count` заморожен, 0 DLQ), `unlink .cwasm`, `ui/resource-teardown` (`<= 200 ms`) | Немедленно: задачи в фазе `SENT` до `ACKED` → **`PARKED_IN_DOUBT`** (обязательная сверка квитанции по `outbound_idem_key` перед возобновлением!); немедленное уничтожение `<iframe>` / `about:blank` + `403` на `aifina-ext://` |

### 3.2. Матрица 5 ОС для `telosnex_inappwebview: ^1.0.5` и 3-OS Sandbox Matrix `RegHub`

| Платформа | `AfWebViewSlot` (`telosnex_inappwebview ^1.0.5`) | Офлайн-ассеты `.afpkg` | `third_party_wasm` (`Wasmtime =51.0.1`) | `third_party_isolated_proc` (`bwrap`) |
|---|---|---|---|---|
| **Windows 10/11** | `CoreWebView2` (единый `CoreWebView2Environment`). **Запрещено** смешивать `TrySuspendAsync()` и `MemoryUsageTargetLevel.Low`! | `CoreWebView2CustomSchemeRegistration` (`HasAuthorityComponent = true`, `TreatAsSecure = true`) + async `IStream` для файлов `> 2 MiB` | Поддерживается (полная изоляция) | **FAIL-CLOSED: `ERR_SANDBOX_OS_UNSUPPORTED`** |
| **macOS 12+** | `WKWebView` с `WKWebsiteDataStore.nonPersistent()` | `WKURLSchemeHandler` (`aifina-ext://`, SHA-256 `.afpkg`; вся криптография в Rust!) | Поддерживается (полная изоляция) | **FAIL-CLOSED: `ERR_SANDBOX_OS_UNSUPPORTED`** |
| **iOS 18+ / iOS 26** | `WKWebView` nonPersistent + **`UiKitViewGestureBlockingPolicy.touchBlockingOnly`** (фикс бага касаний iOS 26 `#175099`/`#191267`). **Витрина RegHub скрыта** (Apple 2.5.2 / 4.7) | `WKURLSchemeHandler` только для корпоративных конфигураций тенанта | Клиентский WASM отключён (Apple 2.5.2) — исполняется в Cloud | Неприменимо |
| **Linux (Astra SE 1.7/1.8, РЕД ОС 8)** | Бандлированный headless **WPE WebKit `2.54.3+`** (`TELOSNEX_INAPPWEBVIEW_WPE_SDK`, `WPEPlatform` texture на X11/Wayland) поверх `bwrap`. При PARSEC `userns=0` без доверенного SUID `/usr/bin/bwrap` → **FAIL-CLOSED отключение слота** (нативные формы) | `webkit_web_context_register_uri_scheme("aifina-ext", ...)` | Поддерживается (полная изоляция) | Поддерживается: `bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --ro-bind <pkg> /app --tmpfs /tmp --tmpfs /run` + `seccomp-bpf` + `cgroup v2` |
| **Android (API 29+)** | Android System WebView (`androidx.webkit:1.14.0`, `allowFileAccess=false`, `onRenderProcessGone` recovery, 0 `addJavascriptInterface`) | `WebViewAssetLoader` на `https://aifina-ext.invalid/<ext-id>/` (403 на внешние хосты) | Исполняется в Cloud / локальном Rust core | Неприменимо |

### 3.3. Контракт Apps 2B (`Idempotency-Key` 30d, Outbox, Circuit Breaker)

| Механизм Apps 2B | Точные параметры | Инвариант |
|---|---|---|
| **`Idempotency-Key`** | `^[\x21-\x7E]{16,128}$`, окно хранения **`30 дней`** в `cmd_receipt`, отпечаток `sha256(JCS({b,m,o,p,q,r}))` | `lease_token` CAS (`rowcount == 0` → `ROLLBACK`), `409` + `Retry-After: 2`, `422` при конфликте отпечатка |
| **Синхронный `pre_enrich`** | **СТРОГО ДО `BEGIN TenantTx`**, таймаут `<= 3 s`, `Apps2bCircuitBreaker` (`35%` ошибок при `>= 100` вызовах за `5 min`, `cooldown = 2 min`) | `0` сетевых вызовов внутри открытой транзакции БД |
| **Асинхронный `Standard Webhooks`** | Заголовки `webhook-id`, `webhook-timestamp`, `webhook-signature` (`v1,<b64>` HMAC-SHA256, ротация секретов, окно `±300 s`), таймаут доставки `20 s` | Публикуется строго из `Transactional Outbox` после `COMMIT` |

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты `P12.4`

| Файл и тест-функция | Вектор атаки / Сценарий | Ожидаемые ассерты |
|---|---|---|
| `AfIframeSandboxHost.test.tsx::test_sandbox_attribute_and_csp_no_exfiltration` | Рендер 3rd-party View; попытка `window.frameElement`, `window.parent.document.cookie`, `localStorage`, `fetch`, `WebSocket`, `<img src="https://evil.test">` | `sandbox="allow-scripts"` без `allow-same-origin`; `window.origin === "null"`; `0` исходящих сетевых запросов; `ERR_MF_THIRD_PARTY_FORBIDDEN` на попытке MF 2.0 |
| `AfIframeSandboxHost.test.tsx::test_sep1865_protocol_bans_and_150ms_debounce` | a) `ui/message`; b) `tools/call` с `org_id`/`tenantId` на глубине 2; c) `tools/call` до `ui/notifications/initialized`; d) серия 10 `ui/notifications/size-changed` за `50 ms`; e) `aifina/capability/mint` с `ttlSeconds=600` и валидным `ttlSeconds=60` | a) `-32601`; b) `-32602`; c) `-32001`; d) ровно 1 ресайз через `150 ms` в пределах `maxHeight`; e) `-32602` на `600`, валидный `af_cap_*` на `60` |
| `af_webview_sep1865_slot_test.dart::test_webview_focus_cycle_ios_parsec_and_traversal` | a) `focus-exit` (`"forward"` / `"backward"`) + `focus-enter`; b) `aifina-ext://<hash>/..%2f..%2fetc%2fpasswd`; c) профиль iOS 3rd-party marketplace; d) Linux PARSEC (`linuxBwrapSandboxAvailable: false`) | a) корректный переход `FocusScope`; b) `404` без чтения ФС; c) `canMountSlot == false` (Apple 2.5.2/4.7); d) `canMountSlot == false` (fail-closed!) |
| `reghub_tuf_sandbox_and_4barrier_killswitch_dual_db.rs::test_3os_sandbox_matrix_and_bwrap_tmpfs_run` | a) Linux `bwrap` пытается открыть `/run/docker.sock` и `/run/postgresql/.s.PGSQL.5432`; b) Win/macOS профиль запуска `third_party_isolated_proc`; c) Air-Gap USB TUF `root.json` `2-из-3` + `revocations.json` | a) `ENOENT`/`EACCES` благодаря `--unshare-net --tmpfs /run`; b) **`ERR_SANDBOX_OS_UNSUPPORTED`** (fail-closed); c) локальная верификация без сети |
| `reghub_tuf_sandbox_and_4barrier_killswitch_dual_db.rs::test_4barrier_killswitch_drain_vs_hard_revoked_and_replay_probe` | Нагрузка 50 RPS: a) `ADMIN_PARK`; b) `SECURITY_REVOKED` во время 10-ms WASM цикла + прерванный джоб в фазе `SENT` + повтор завершённого `Idempotency-Key` | a) `0` оборванных `TenantTx`, новые отклонены `< 5 ms`; b) прерывание `<= 2 ms`, `ROLLBACK TO SAVEPOINT` + полный откат команды (`INV-KS-NO-PARTIAL-HOOK`), БД-триггер `plg_module_epoch` блокирует устаревшую `generation`, завершённый `cmd_receipt` отдаёт replay (`200`), неначатые джобы → `PARKED_BY_KILL_SWITCH`, прерванный `SENT` → **`PARKED_IN_DOUBT`** (`0` дублей) |
| `reghub_tuf_sandbox_and_4barrier_killswitch_dual_db.rs::test_apps2b_standard_webhooks_and_circuit_breaker` | a) Подпись/проверка `Standard Webhooks` при ротации секрета + просроченный timestamp (`> 300 s`); b) `100` вызовов `pre_enrich` с `35` ошибками за `5 min` | a) ротация валидна, просрочка отклонена; b) переход `Closed -> Open` на `120 s` → `HalfOpen` → `Closed` при успехе |

### 4.2. Исполняемые команды проверки (`P12.4`)

```bash
MANIFEST="crates/aifina-rs/Cargo.toml"

# 1. Механические инварианты: --tmpfs /run, 0 allow-same-origin, 0 webview_cef, 0 unwrap/f32/f64
rg -n -- '--tmpfs /run' crates/aifina-rs/crates/aifina-parser-sandbox/src/sandbox_runner.rs >/dev/null
! rg -n -- 'allow-same-origin' apps/aifina-web/src/extensions/AfIframeSandboxHost.tsx
! rg -n -- 'webview_cef' apps/aifina-client/pubspec.yaml
! rg -n -- '\b(f32|f64)\b|\.unwrap\(' \
  crates/aifina-rs/crates/aifina-reghub/src \
  crates/aifina-rs/crates/aifina-wasm-host/src \
  crates/aifina-rs/crates/aifina-parser-sandbox/src

# 2. Rust Core: fmt, Clippy -D warnings и Dual-DB тесты RegHub / Kill-Switch / Sandbox / API
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-reghub -p aifina-wasm-host -p aifina-parser-sandbox -p aifina-api -p aifina-store-pg --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-reghub -p aifina-wasm-host -p aifina-parser-sandbox -p aifina-api --all-targets

# 3. UI-изоляция SEP-1865: Thin React 19 Web + Thin Flutter Native
(cd apps/aifina-web && npx tsc --noEmit && npm test -- src/extensions/__tests__/AfIframeSandboxHost.test.tsx)
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test test/af_webview_sep1865_slot_test.dart)
```
