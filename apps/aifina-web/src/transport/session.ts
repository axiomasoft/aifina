// Same-origin sign-in host exchanges its short-lived bearer without navigating the form.
import {bff} from './bffClient';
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
}

const RETURN_TARGET_KEY = 'aifina:return-target';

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

export function resolveTargetForInstance(
  targetPath: string,
  instance: InstanceOption,
): { ok: true; path: string } | { ok: false; reason: string } {
  const safe = sanitizeReturnTarget(targetPath);
  const parsed = new URL(safe, 'https://local.invalid');
  const queryOrg = parsed.searchParams.get('org') ?? parsed.searchParams.get('orgId');
  const pathOrgMatch = /^\/orgs\/([^/]+)/.exec(parsed.pathname);
  const targetOrg = queryOrg ?? pathOrgMatch?.[1] ?? null;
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
    if (
      payload && typeof payload === 'object'
      && 'destinations' in payload && Array.isArray(payload.destinations)
      && payload.destinations.length === 0
      && (!('active' in payload) || payload.active === null)
    ) {
      return { status: 'empty', requestId, code: '' };
    }
    return { status: 'authenticated', requestId, code: '' };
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
