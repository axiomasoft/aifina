import {defineComponent, shallowRef, watch, onUnmounted} from 'vue';

const FORBIDDEN_BOUNDARY_KEYS = new Set<string>(['org_id', 'orgId', 'tenant_id', 'tenantId']);
const ALLOWED_TOOL_NAMES = new Set<string>(['aifina.query', 'aifina.command']);
const ALLOWED_DISPLAY_MODES = new Set<string>(['inline', 'fullscreen', 'pip']);
const HTTPS_URL_RE = /^https:\/\/[^\s]+$/;
const SCOPE_RE = /^[a-z]+:[a-z_]+:(read|write_draft)$/;
const IDEMPOTENCY_KEY_RE = /^[\x21-\x7E]{16,128}$/;
const RESIZE_DEBOUNCE_MS = 150;
const TEARDOWN_BUDGET_MS = 200;
const MAX_PARAMS_DEPTH = 32;

export type AfKillReason = 'SECURITY_REVOKED' | 'COMPAT_GATE' | 'ADMIN_PARK';

export interface AfMintedCapability {
  readonly capabilityToken: string;
  readonly expiresAtEpochMs: number;
}

export interface AfIframeSandboxHostProps {
  readonly extensionId: string;
  readonly proxyOrigin: string;
  readonly proxySrc: string;
  readonly maxHeightPx?: number | undefined;
  readonly onToolCall: (
    name: 'aifina.query' | 'aifina.command',
    args: Record<string, unknown>,
  ) => Promise<unknown>;
  readonly onMintCapability: (scopes: string[], ttlSeconds: number) => Promise<AfMintedCapability>;
  readonly onOpenLink: (url: string) => Promise<void>;
  readonly onFocusExit: (direction: 'forward' | 'backward') => void;
  readonly killReason?: AfKillReason | undefined;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function containsForbiddenTenantKey(obj: unknown, depth = 0): boolean {
  if (depth > MAX_PARAMS_DEPTH) return true;
  if (obj === null || typeof obj !== 'object') return false;
  if (Array.isArray(obj)) return obj.some((v) => containsForbiddenTenantKey(v, depth + 1));
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    if (FORBIDDEN_BOUNDARY_KEYS.has(k) || containsForbiddenTenantKey(v, depth + 1)) return true;
  }
  return false;
}

function validateProxyUrls(proxyOrigin: string, proxySrc: string): void {
  const parsedOrigin = new URL(proxyOrigin);
  if (
    parsedOrigin.protocol !== 'https:' ||
    !parsedOrigin.hostname.endsWith('.apps.aifina.ru') ||
    parsedOrigin.origin !== proxyOrigin ||
    new URL(proxySrc).origin !== parsedOrigin.origin
  ) {
    throw new Error(`Invalid Sandbox Proxy origin/src: ${proxyOrigin} ${proxySrc}`);
  }
}

export const AfIframeSandboxHost = defineComponent((props:AfIframeSandboxHostProps) => {
  const {
  extensionId,
  proxyOrigin,
  proxySrc,
  maxHeightPx = 640,
  onToolCall,
  onMintCapability,
  onOpenLink,
  onFocusExit,
  } = props;
  validateProxyUrls(proxyOrigin, proxySrc);

  const iframeRef = shallowRef<HTMLIFrameElement | null>(null);
  const initializedRef = shallowRef(false);
  const killedRef = shallowRef(false);
  const resizeTimerRef = shallowRef<number | null>(null);
  const slotHeight = shallowRef(360);
  const mounted = shallowRef(true);

  const postToView = (message: unknown): void => {
    iframeRef.value?.contentWindow?.postMessage(message, '*');
  };

  watch(() => props.killReason, (killReason, _, cleanup) => {
    if (killReason === undefined) return;
    killedRef.value = true;
    initializedRef.value = false;
    if (resizeTimerRef.value !== null) {
      window.clearTimeout(resizeTimerRef.value);
      resizeTimerRef.value = null;
    }
    if (killReason === 'SECURITY_REVOKED') {
      mounted.value = false;
      return;
    }
    postToView({
      jsonrpc: '2.0',
      id: `teardown-${Date.now()}`,
      method: 'ui/resource-teardown',
      params: { reason: 'PARKED_BY_KILL_SWITCH' },
    });
    const timer = window.setTimeout(() => mounted.value = false, TEARDOWN_BUDGET_MS);
    cleanup(() => window.clearTimeout(timer));
  }, {immediate:true});

  {
    const postReply = (
      id: string | number,
      payload: { result?: unknown; error?: { code: number; message: string } },
    ): void => {
      if (killedRef.value) return;
      postToView({ jsonrpc: '2.0', id, ...payload });
    };

    const handleMessage = async (event: MessageEvent<unknown>): Promise<void> => {
      if (killedRef.value) return;
      if (event.source === null || event.source !== iframeRef.value?.contentWindow) return;
      if (event.origin !== 'null') return;

      let parsed: unknown;
      try {
        parsed = typeof event.data === 'string' ? JSON.parse(event.data) : event.data;
      } catch {
        return;
      }
      if (!isRecord(parsed) || parsed.jsonrpc !== '2.0' || typeof parsed.method !== 'string') {
        return;
      }
      const rawId = parsed.id;
      const hasId = rawId !== undefined && rawId !== null;
      if (hasId && typeof rawId !== 'string' && typeof rawId !== 'number') return;
      const id = rawId as string | number;
      const params = isRecord(parsed.params) ? parsed.params : {};

      if (parsed.method === 'ui/message') {
        if (hasId) {
          postReply(id, { error: { code: -32601, message: 'Method ui/message is disabled' } });
        }
        return;
      }
      if (containsForbiddenTenantKey(params)) {
        if (hasId) {
          postReply(id, { error: { code: -32602, message: 'Forbidden boundary parameter' } });
        }
        return;
      }

      switch (parsed.method) {
        case 'ui/initialize': {
          if (!hasId) return;
          postReply(id, {
            result: {
              protocolVersion: '2026-01-26',
              hostInfo: { name: 'aifina-web', version: '2.0.0' },
              hostCapabilities: {
                openLinks: {},
                serverTools: { listChanged: false },
                sandbox: { cspEnforced: true },
              },
              hostContext: {
                theme: 'light',
                displayMode: 'inline',
                availableDisplayModes: ['inline', 'fullscreen'],
              },
            },
          });
          return;
        }
        case 'ui/notifications/initialized': {
          if (!hasId) initializedRef.value = true;
          return;
        }
        case 'ui/notifications/size-changed': {
          if (hasId) return;
          const nextH = Number(params.height);
          if (!Number.isFinite(nextH) || nextH < 64) return;
          if (resizeTimerRef.value !== null) window.clearTimeout(resizeTimerRef.value);
          resizeTimerRef.value = window.setTimeout(() => {
            slotHeight.value = Math.min(Math.round(nextH), maxHeightPx);
          }, RESIZE_DEBOUNCE_MS);
          return;
        }
        case 'aifina/notifications/focus-exit': {
          if (hasId) return;
          if (params.direction === 'forward' || params.direction === 'backward') {
            onFocusExit(params.direction);
          }
          return;
        }
        case 'ui/request-display-mode': {
          if (!hasId) return;
          const mode = typeof params.mode === 'string' ? params.mode : '';
          if (!ALLOWED_DISPLAY_MODES.has(mode)) {
            postReply(id, { error: { code: -32602, message: 'Invalid display mode' } });
            return;
          }
          postReply(id, { result: { mode } });
          return;
        }
        case 'tools/call': {
          if (!hasId) return;
          if (!initializedRef.value) {
            postReply(id, { error: { code: -32001, message: 'Bridge not initialized' } });
            return;
          }
          const toolName = String(params.name ?? '');
          if (!ALLOWED_TOOL_NAMES.has(toolName)) {
            postReply(id, { error: { code: -32602, message: `Tool not allowed: ${toolName}` } });
            return;
          }
          const args = isRecord(params.arguments) ? params.arguments : {};
          if (containsForbiddenTenantKey(args)) {
            postReply(id, { error: { code: -32602, message: 'Forbidden boundary parameter' } });
            return;
          }
          if (
            toolName === 'aifina.command' &&
            (typeof args.idempotencyKey !== 'string' || !IDEMPOTENCY_KEY_RE.test(args.idempotencyKey))
          ) {
            postReply(id, { error: { code: -32602, message: 'Missing valid idempotencyKey' } });
            return;
          }
          try {
            const result = await onToolCall(toolName as 'aifina.query' | 'aifina.command', args);
            postReply(id, { result });
          } catch (e) {
            postReply(id, {
              error: { code: -32003, message: e instanceof Error ? e.message : 'Tool call denied' },
            });
          }
          return;
        }
        case 'aifina/capability/mint': {
          if (!hasId) return;
          if (!initializedRef.value) {
            postReply(id, { error: { code: -32001, message: 'Bridge not initialized' } });
            return;
          }
          const rawScopes = Array.isArray(params.scopes) ? params.scopes : [];
          const scopes = rawScopes.filter((s): s is string => typeof s === 'string');
          const ttl = Number(params.ttlSeconds);
          if (
            scopes.length !== rawScopes.length ||
            scopes.length < 1 ||
            scopes.length > 8 ||
            !scopes.every((s) => SCOPE_RE.test(s)) ||
            !Number.isInteger(ttl) ||
            ttl < 15 ||
            ttl > 300
          ) {
            postReply(id, {
              error: { code: -32602, message: 'Invalid capability scopes or ttlSeconds' },
            });
            return;
          }
          try {
            const minted = await onMintCapability(scopes, ttl);
            postReply(id, { result: minted });
          } catch (e) {
            postReply(id, {
              error: { code: -32003, message: e instanceof Error ? e.message : 'Mint denied' },
            });
          }
          return;
        }
        case 'ui/open-link': {
          if (!hasId) return;
          if (!initializedRef.value) {
            postReply(id, { error: { code: -32001, message: 'Bridge not initialized' } });
            return;
          }
          const url = String(params.url ?? '');
          if (!HTTPS_URL_RE.test(url) || url.length > 2048) {
            postReply(id, { error: { code: -32602, message: 'Only https:// URLs allowed' } });
            return;
          }
          try {
            await onOpenLink(url);
            postReply(id, { result: {} });
          } catch (e) {
            postReply(id, {
              error: { code: -32003, message: e instanceof Error ? e.message : 'Link denied' },
            });
          }
          return;
        }
        default: {
          if (hasId) {
            postReply(id, { error: { code: -32601, message: `Unknown method: ${parsed.method}` } });
          }
        }
      }
    };

    const listener = (ev: MessageEvent<unknown>): void => {
      void handleMessage(ev);
    };
    window.addEventListener('message', listener);
    onUnmounted(() => {
      window.removeEventListener('message', listener);
      if (resizeTimerRef.value !== null) window.clearTimeout(resizeTimerRef.value);
    });
  }

  return () => {
  if (!mounted.value) return null;

  return (
    <div style={{ overflow: 'hidden', isolation: 'isolate', contain: 'strict', height: `${slotHeight.value}px` }}>
      <iframe
        ref={iframeRef}
        title={`aifina-ext-${extensionId}`}
        src={proxySrc}
        sandbox="allow-scripts"
        referrerpolicy="no-referrer"
        style={{ width: '100%', height: '100%', border: 0 }}
      />
    </div>
  );
  };
}, {props:['extensionId','proxyOrigin','proxySrc','maxHeightPx','onToolCall','onMintCapability','onOpenLink','onFocusExit','killReason']});
