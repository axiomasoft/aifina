// Same-origin sign-in host exchanges its short-lived bearer without navigating the form.
import {bff, classifyBffFailure, type BffFailureKind, type BffWriteBlocked} from './bffClient';
import {HttpProblem, isJsonContentType, readRequestId} from './http';
import {parseWireJson} from '../money/wireMoney';

export type EntryState = 'checking' | 'login' | 'select' | 'empty' | 'ready' | 'error';

export interface InstanceOption {
  readonly id: string;
  readonly title: string;
  readonly orgId: string;
  readonly empty?: boolean;
  readonly homePath?: string;
}

export interface SessionProbeResult {
  readonly status: 'authenticated' | 'unauthenticated' | 'empty' | 'error';
  readonly requestId: string;
  readonly code: string;
  readonly orgId?: string;
  readonly writeBlocked?: BffWriteBlocked;
  readonly writeFailureKind?: BffFailureKind;
  readonly writeErrorCode?: string;
  readonly writeRequestId?: string;
}

const RETURN_TARGET_KEY = 'aifina:return-target';
const CONSUMED_CALLBACK_KEY = 'aifina:consumed-callback-hashes';
const inFlightCallbackHashes = new Set<string>();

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

function markHashConsumed(hash: string, storage: Storage | undefined): void {
  try {
    const list = readConsumedHashes(storage).filter(h => h !== hash);
    list.push(hash);
    storage?.setItem(CONSUMED_CALLBACK_KEY, JSON.stringify(list.slice(-16)));
  } catch {
    // Ignore privacy-mode storage errors.
  }
}

export function resetCallbackMemoryGuardForTests(): void {
  inFlightCallbackHashes.clear();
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
 * Completes a one-time portal callback exchange at most once per token fingerprint.
 * Callers must strip the query string from browser history before or alongside this call.
 */
export async function completeAuthCallback(options: {
  readonly token: string;
  readonly target: string;
  readonly exchange?: (token: string) => Promise<void>;
  readonly storage?: Storage | undefined;
}): Promise<CallbackOutcome> {
  const target = sanitizeReturnTarget(options.target);
  const token = options.token.trim();
  const storage = 'storage' in options ? options.storage : globalThis.sessionStorage;
  if (!token) {
    return { status: 'missing', target };
  }
  const hash = await fingerprintToken(token);
  if (inFlightCallbackHashes.has(hash) || readConsumedHashes(storage).includes(hash)) {
    return { status: 'already_consumed', target };
  }
  inFlightCallbackHashes.add(hash);
  markHashConsumed(hash, storage);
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

export async function startSession(bearer:string) {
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

export function resolveTargetForInstance(
  targetPath: string,
  instance: InstanceOption,
): { ok: true; path: string } | { ok: false; reason: string } {
  const safe = sanitizeReturnTarget(targetPath);
  const targetOrg = extractTargetOrg(safe);
  if (targetOrg && targetOrg !== instance.orgId) {
    return {
      ok: false,
      reason: 'Сохранённая ссылка относится к другой компании. Выберите подходящую установку или откройте главную страницу выбранной установки.',
    };
  }
  return { ok: true, path: safe };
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
    const headerOrgId = (response.headers.get('x-aifina-org-id') ?? '').trim();
    const bodyOrgId = payload && typeof payload === 'object' && 'orgId' in payload && typeof payload.orgId === 'string'
      ? payload.orgId.trim()
      : '';
    const orgId = bodyOrgId || headerOrgId;
    let writeBlocked: BffWriteBlocked | undefined;
    let writeFailureKind: BffFailureKind | undefined;
    let writeErrorCode: string | undefined;
    let writeRequestId: string | undefined;
    try {
      await bff.restore(signal);
    } catch (restoreErr) {
      if (signal?.aborted) {
        return { status: 'error', requestId, code: 'aifina.transport.aborted' };
      }
      const kind = classifyBffFailure(restoreErr);
      if (kind === 'reauth_required') {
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
    const isEmpty = Boolean(
      payload && typeof payload === 'object'
      && 'destinations' in payload && Array.isArray(payload.destinations)
      && payload.destinations.length === 0
      && (!('active' in payload) || payload.active === null),
    );
    return {
      status: isEmpty ? 'empty' : 'authenticated',
      requestId,
      code: '',
      ...(orgId ? { orgId } : {}),
      ...(writeFailureKind ? { writeFailureKind } : {}),
      ...(writeBlocked && writeBlocked !== 'none' ? { writeBlocked } : {}),
      ...(writeErrorCode ? { writeErrorCode } : {}),
      ...(writeRequestId ? { writeRequestId } : {}),
    };
  } catch (error) {
    if (error instanceof HttpProblem) {
      if (error.status === 401) {
        return { status: 'unauthenticated', requestId: error.requestId, code: error.code };
      }
      if (error.status === 403 && error.code === 'aifina.auth.permission_denied') {
        return { status: 'empty', requestId: error.requestId, code: error.code };
      }
      return { status: 'error', requestId: error.requestId, code: error.code };
    }
    return { status: 'error', requestId: '', code: 'aifina.transport.network_error' };
  }
}
