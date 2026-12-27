// Same-origin sign-in host exchanges its short-lived bearer without navigating the form.
import {bff, classifyBffFailure, type BffFailureKind, type BffWriteBlocked} from './bffClient';
import {HttpProblem, isJsonContentType, readRequestId} from './http';
import {parseWireJson} from '../money/wireMoney';

export type EntryState = 'checking' | 'login' | 'select' | 'empty' | 'forbidden' | 'ready' | 'error';

export interface InstanceOption {
  readonly id: string;
  readonly title: string;
  readonly orgId: string;
  readonly empty?: boolean;
  readonly homePath?: string;
}

export interface PortalEntryConfig {
  readonly loginUrl: string;
  readonly registerUrl: string;
  readonly instancesUrl: string;
}

export interface SessionProbeResult {
  readonly status: 'authenticated' | 'unauthenticated' | 'empty' | 'forbidden' | 'error';
  readonly requestId: string;
  readonly code: string;
  readonly orgId?: string;
  readonly actorId?: string;
  readonly writeBlocked?: BffWriteBlocked;
  readonly writeFailureKind?: BffFailureKind;
  readonly writeErrorCode?: string;
  readonly writeRequestId?: string;
}

const RETURN_TARGET_KEY = 'aifina:return-target';
const CONSUMED_CALLBACK_KEY = 'aifina:consumed-callback-hashes';
const CALLBACK_CHANNEL_NAME = 'aifina:callback-consumed';
const inFlightCallbackHashes = new Set<string>();
const consumedCallbackHashesMem = new Set<string>();

let callbackChannel: BroadcastChannel | undefined;
function ensureCallbackChannel(): BroadcastChannel | undefined {
  if (typeof BroadcastChannel === 'undefined') return undefined;
  if (!callbackChannel) {
    try {
      callbackChannel = new BroadcastChannel(CALLBACK_CHANNEL_NAME);
      callbackChannel.onmessage = (event: MessageEvent<unknown>) => {
        if (event.data && typeof event.data === 'object' && 'hash' in event.data && typeof event.data.hash === 'string') {
          consumedCallbackHashesMem.add(event.data.hash);
        }
      };
    } catch {
      return undefined;
    }
  }
  return callbackChannel;
}

export type CallbackOutcome =
  | { readonly status: 'completed'; readonly target: string }
  | { readonly status: 'already_consumed'; readonly target: string }
  | { readonly status: 'missing'; readonly target: string }
  | { readonly status: 'failed'; readonly target: string; readonly code: string; readonly requestId: string };

async function fingerprintToken(raw: string): Promise<string> {
  if (typeof crypto !== 'undefined' && crypto.subtle) {
    const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(raw));
    return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, '0')).join('');
  }
  // Fallback non-reversible FNV-1a mix for environments lacking SubtleCrypto.
  let h = 2166136261;
  for (let i = 0; i < raw.length; i++) {
    h ^= raw.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return `fnv_${(h >>> 0).toString(16).padStart(8, '0')}`;
}

function readConsumedHashes(storage: Storage | undefined): string[] {
  try {
    const raw = storage?.getItem(CONSUMED_CALLBACK_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}

function markHashConsumed(hash: string, storages: Array<Storage | undefined>): void {
  consumedCallbackHashesMem.add(hash);
  for (const storage of storages) {
    if (!storage) continue;
    try {
      const list = readConsumedHashes(storage).filter(h => h !== hash);
      list.push(hash);
      storage.setItem(CONSUMED_CALLBACK_KEY, JSON.stringify(list.slice(-16)));
    } catch {
      // Ignore privacy-mode or quota storage errors.
    }
  }
  try {
    ensureCallbackChannel()?.postMessage({ hash });
  } catch {
    // Ignore BroadcastChannel failures.
  }
}

export function resetCallbackMemoryGuardForTests(): void {
  inFlightCallbackHashes.clear();
  consumedCallbackHashesMem.clear();
}

export interface CallbackParams {
  readonly token: string;
  readonly target: string;
}

export function extractCallbackParams(
  query: Record<string, unknown>,
  fallbackTarget = '/',
): CallbackParams {
  const first = (value: unknown): string => {
    if (typeof value === 'string') return value.trim();
    if (Array.isArray(value) && typeof value[0] === 'string') return value[0].trim();
    return '';
  };
  const token = first(query.code) || first(query.bearer);
  const rawNext = first(query.next) || first(query.returnTo) || fallbackTarget;
  return { token, target: sanitizeReturnTarget(rawNext) };
}

/**
 * Completes a one-time portal callback exchange at most once per token fingerprint across
 * the current tab, sibling tabs (localStorage + BroadcastChannel), and in-flight calls.
 * Server-side single-use authority remains `aifina_cp.bff_session` (`ON CONFLICT DO NOTHING`).
 * Callers must strip the query string from browser history before or alongside this call.
 */
function safeGlobalLocalStorage(): Storage | undefined {
  try {
    return globalThis.localStorage;
  } catch {
    return undefined;
  }
}

export async function completeAuthCallback(options: {
  readonly token: string;
  readonly target: string;
  readonly exchange?: (token: string) => Promise<void>;
  readonly storage?: Storage | undefined;
  readonly sharedStorage?: Storage | undefined;
}): Promise<CallbackOutcome> {
  const target = sanitizeReturnTarget(options.target);
  const token = options.token.trim();
  const storage = 'storage' in options ? options.storage : globalThis.sessionStorage;
  const sharedStorage = 'sharedStorage' in options ? options.sharedStorage : safeGlobalLocalStorage();
  if (!token) {
    return { status: 'missing', target };
  }
  ensureCallbackChannel();
  const hash = await fingerprintToken(token);
  const alreadySeen = inFlightCallbackHashes.has(hash)
    || consumedCallbackHashesMem.has(hash)
    || readConsumedHashes(storage).includes(hash)
    || (sharedStorage !== undefined && readConsumedHashes(sharedStorage).includes(hash));
  if (alreadySeen) {
    return { status: 'already_consumed', target };
  }
  inFlightCallbackHashes.add(hash);
  markHashConsumed(hash, [storage, sharedStorage]);
  try {
    const exchange = options.exchange ?? startSession;
    await exchange(token);
    clearReturnTarget(storage);
    return { status: 'completed', target };
  } catch (error) {
    if (error instanceof HttpProblem) {
      return { status: 'failed', target, code: error.code, requestId: error.requestId };
    }
    return { status: 'failed', target, code: 'aifina.auth.callback_failed', requestId: '' };
  } finally {
    inFlightCallbackHashes.delete(hash);
  }
}

export async function startSession(bearer: string) {
  await bff.login(bearer);
  window.dispatchEvent(new Event('aifina:session-ready'));
}

export function sanitizeReturnTarget(raw: string | null | undefined): string {
  if (!raw) return '/';
  const trimmed = raw.trim();
  if (!trimmed.startsWith('/') || trimmed.startsWith('//') || /[\u0000-\u001f\u007f\\]/.test(trimmed)) {
    return '/';
  }
  const pathOnly = trimmed.split(/[?#]/, 1)[0] ?? '/';
  if (pathOnly === '/auth/callback' || pathOnly.startsWith('/auth/callback/')) {
    return '/';
  }
  return trimmed;
}

export function sanitizePortalUrl(raw: string | null | undefined): string {
  if (!raw) return '';
  const trimmed = raw.trim();
  if (!trimmed || /[\u0000-\u001f\u007f\\]/.test(trimmed)) return '';
  if (trimmed.startsWith('/') && !trimmed.startsWith('//')) return trimmed;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === 'https:') return parsed.toString();
  } catch {
    return '';
  }
  return '';
}

function readMetaContent(name: string): string {
  if (typeof document === 'undefined') return '';
  return document.querySelector(`meta[name="${name}"]`)?.getAttribute('content')?.trim() ?? '';
}

export function readPortalEntryConfig(): PortalEntryConfig {
  const env = import.meta.env as Record<string, string | undefined>;
  const loginRaw = readMetaContent('aifina-login-url') || env.VITE_AIFINA_LOGIN_URL || '';
  const registerRaw = readMetaContent('aifina-register-url') || env.VITE_AIFINA_REGISTER_URL || '';
  const instancesRaw = readMetaContent('aifina-instances-url') || env.VITE_AIFINA_INSTANCES_URL || '';
  return {
    loginUrl: sanitizePortalUrl(loginRaw),
    registerUrl: sanitizePortalUrl(registerRaw),
    instancesUrl: sanitizePortalUrl(instancesRaw),
  };
}

function isValidInstanceOption(value: unknown): value is InstanceOption {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const item = value as Record<string, unknown>;
  return typeof item.id === 'string' && item.id.trim().length > 0
    && typeof item.title === 'string' && item.title.trim().length > 0
    && typeof item.orgId === 'string' && item.orgId.trim().length > 0;
}

export async function fetchPortalInstances(url: string, signal?: AbortSignal): Promise<InstanceOption[]> {
  const safeUrl = sanitizePortalUrl(url);
  if (!safeUrl) {
    throw new TypeError('Invalid instances URL');
  }
  const init: RequestInit = {
    credentials: 'same-origin',
    ...(signal ? { signal } : {}),
  };
  const response = await bff.request(safeUrl, init);
  if (!isJsonContentType(response.headers.get('content-type'))) {
    throw HttpProblem.unexpectedContentType(response.status, readRequestId(response));
  }
  const payload: unknown = parseWireJson(await response.text());
  const rawList = Array.isArray(payload)
    ? payload
    : (payload && typeof payload === 'object' && 'instances' in payload && Array.isArray(payload.instances)
      ? payload.instances
      : null);
  if (!rawList || !rawList.every(isValidInstanceOption)) {
    throw new TypeError('Invalid instances payload');
  }
  return rawList;
}

export function saveReturnTarget(path: string, storage: Storage | undefined = globalThis.sessionStorage): void {
  const safe = sanitizeReturnTarget(path);
  try {
    storage?.setItem(RETURN_TARGET_KEY, safe);
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function readReturnTarget(storage: Storage | undefined = globalThis.sessionStorage): string {
  try {
    return sanitizeReturnTarget(storage?.getItem(RETURN_TARGET_KEY));
  } catch {
    return '/';
  }
}

export function clearReturnTarget(storage: Storage | undefined = globalThis.sessionStorage): void {
  try {
    storage?.removeItem(RETURN_TARGET_KEY);
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function extractTargetOrg(targetPath: string): string | null {
  const safe = sanitizeReturnTarget(targetPath);
  const parsed = new URL(safe, 'https://local.invalid');
  const queryOrg = (parsed.searchParams.get('org') ?? parsed.searchParams.get('orgId') ?? '').trim();
  const pathOrgMatch = /^\/orgs\/([^/]+)/.exec(parsed.pathname);
  let pathOrg = '';
  if (pathOrgMatch?.[1]) {
    try {
      pathOrg = decodeURIComponent(pathOrgMatch[1]).trim();
    } catch {
      pathOrg = '';
    }
  }
  return queryOrg || pathOrg || null;
}

export function isDocumentDeepLink(targetPath: string): boolean {
  const safe = sanitizeReturnTarget(targetPath);
  const parsed = new URL(safe, 'https://local.invalid');
  return /^\/(?:docs?|documents?|primary)(?:\/|$)/.test(parsed.pathname);
}

export function resolveTargetForInstance(
  targetPath: string,
  instance: InstanceOption,
  confirmedTargetOrgId?: string | null,
): { ok: true; path: string } | { ok: false; reason: string } {
  const safe = sanitizeReturnTarget(targetPath);
  const targetOrg = extractTargetOrg(safe);
  if (targetOrg && targetOrg !== instance.orgId) {
    return {
      ok: false,
      reason: 'Сохранённая ссылка относится к другой компании. Выберите подходящую установку или откройте главную страницу выбранной установки.',
    };
  }
  if (!targetOrg && isDocumentDeepLink(safe) && confirmedTargetOrgId !== instance.orgId) {
    return {
      ok: false,
      reason: 'Не удалось подтвердить принадлежность ссылки выбранной компании. Выберите другую установку или откройте главную страницу выбранной установки.',
    };
  }
  return { ok: true, path: safe };
}

function isValidShellDestination(value: unknown): boolean {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const d = value as Record<string, unknown>;
  return typeof d.role === 'string' && d.role.trim().length > 0
    && typeof d.screenKey === 'string' && d.screenKey.trim().length > 0
    && typeof d.title === 'string' && d.title.trim().length > 0
    && Array.isArray(d.navSections)
    && d.navSections.every(section => typeof section === 'string');
}

export function isValidShellPayload(payload: unknown): payload is { active: unknown; destinations: unknown[]; orgId?: string } {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) return false;
  const p = payload as Record<string, unknown>;
  if (!('active' in p) || !Array.isArray(p.destinations)) return false;
  if (!p.destinations.every(isValidShellDestination)) return false;
  return p.active === null || isValidShellDestination(p.active);
}

export async function probeActiveSession(signal?: AbortSignal): Promise<SessionProbeResult> {
  try {
    const init: RequestInit = {
      headers: { 'AiFina-Version': '2026-10-01' },
      credentials: 'same-origin',
      ...(signal ? { signal } : {}),
    };
    const response = await bff.request('/api/v1/ui/shell', init);
    const requestId = readRequestId(response);
    if (!isJsonContentType(response.headers.get('content-type'))) {
      return { status: 'error', requestId, code: 'aifina.transport.unexpected_content_type' };
    }
    const payload: unknown = parseWireJson(await response.text());
    if (!isValidShellPayload(payload)) {
      return { status: 'error', requestId, code: 'aifina.transport.invalid_shell_payload' };
    }
    const headerOrgId = (response.headers.get('x-aifina-org-id') ?? '').trim();
    const bodyOrgId = 'orgId' in payload && typeof payload.orgId === 'string'
      ? payload.orgId.trim()
      : '';
    const orgId = bodyOrgId || headerOrgId;
    const headerActorId = (response.headers.get('x-aifina-actor-id') ?? '').trim();
    const bodyActorId = 'actorId' in payload && typeof payload.actorId === 'string'
      ? payload.actorId.trim()
      : '';
    const actorId = bodyActorId || headerActorId;
    let writeBlocked: BffWriteBlocked | undefined;
    let writeFailureKind: BffFailureKind | undefined;
    let writeErrorCode: string | undefined;
    let writeRequestId: string | undefined;
    try {
      bff.setExpectedScope({orgId, actorId});
      await bff.restore(signal);
    } catch (restoreErr) {
      if (signal?.aborted) {
        return { status: 'error', requestId, code: 'aifina.transport.aborted' };
      }
      const kind = classifyBffFailure(restoreErr);
      if (kind === 'reauth_required') {
        bff.setExpectedScope(null);
        return {
          status: 'unauthenticated',
          requestId: restoreErr instanceof HttpProblem ? restoreErr.requestId || requestId : requestId,
          code: restoreErr instanceof HttpProblem ? restoreErr.code : 'aifina.auth.unauthenticated',
        };
      }
      if (kind !== 'aborted') {
        writeFailureKind = kind;
        writeBlocked = bff.writeState().blocked;
        writeErrorCode = restoreErr instanceof HttpProblem
          ? restoreErr.code
          : (kind === 'origin_misconfigured' ? 'aifina.auth.origin_mismatch' : 'aifina.transport.network_error');
        writeRequestId = restoreErr instanceof HttpProblem ? restoreErr.requestId : '';
      }
    }
    const isEmpty = payload.destinations.length === 0 && payload.active === null;
    return {
      status: isEmpty ? 'empty' : 'authenticated',
      requestId,
      code: '',
      ...(orgId ? { orgId } : {}),
      ...(actorId ? { actorId } : {}),
      ...(writeFailureKind ? { writeFailureKind } : {}),
      ...(writeBlocked && writeBlocked !== 'none' ? { writeBlocked } : {}),
      ...(writeErrorCode ? { writeErrorCode } : {}),
      ...(writeRequestId ? { writeRequestId } : {}),
    };
  } catch (error) {
    if (error instanceof HttpProblem) {
      if (error.status === 401) {
        bff.setExpectedScope(null);
        return { status: 'unauthenticated', requestId: error.requestId, code: error.code };
      }
      if (error.status === 403) {
        bff.setExpectedScope(null);
        return { status: 'forbidden', requestId: error.requestId, code: error.code || 'aifina.auth.permission_denied' };
      }
      return { status: 'error', requestId: error.requestId, code: error.code };
    }
    return { status: 'error', requestId: '', code: 'aifina.transport.network_error' };
  }
}
