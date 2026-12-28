import createClient from 'openapi-fetch';
import type {paths} from '@api';
import {fetchWithTimeout, HttpProblem, isJsonContentType} from './http';
import {parseWireJson} from '../money/wireMoney';

export type BffFailureKind =
  | 'reauth_required'
  | 'permission_denied'
  | 'origin_misconfigured'
  | 'csrf_rejected'
  | 'unavailable'
  | 'protocol_error'
  | 'aborted'
  | 'unknown';

export type BffWriteBlocked =
  | 'none'
  | 'reauth_required'
  | 'permission_denied'
  | 'origin_misconfigured'
  | 'csrf_rejected'
  | 'unavailable';

export function classifyBffFailure(error: unknown): BffFailureKind {
  if ((error instanceof DOMException && error.name === 'AbortError')
    || (error instanceof Error && error.name === 'AbortError')) {
    return 'aborted';
  }
  if (error instanceof HttpProblem) {
    if (error.status === 401) return 'reauth_required';
    if (error.status === 403) {
      if (error.code === 'aifina.auth.csrf_rejected') {
        return error.reason === 'ORIGIN_MISMATCH'
          ? 'origin_misconfigured'
          : 'csrf_rejected';
      }
      return 'permission_denied';
    }
    if (error.status === 503) return 'unavailable';
    if (error.code === 'aifina.transport.unexpected_content_type') return 'protocol_error';
    return 'unknown';
  }
  if (error instanceof TypeError) {
    if (error.message === 'Expected same-origin BFF') return 'origin_misconfigured';
    if (error.message === 'Invalid BFF session' || error.message === 'Invalid logout acknowledgement') {
      return 'protocol_error';
    }
    return 'unavailable';
  }
  return 'unknown';
}

export function createBffClient(expired: () => void) {
  let csrf = '';
  let expiresAt = 0;
  let generation = 0;
  let expectedOrgId = '';
  let expectedActorId = '';
  let blocked: BffWriteBlocked = 'none';
  let restoring: Promise<void> | null = null;
  function clear() {
    generation++;
    csrf = '';
    expiresAt = 0;
    expectedOrgId = '';
    expectedActorId = '';
    restoring = null;
  }
  function setExpectedScope(scope: { readonly orgId?: string | undefined; readonly actorId?: string | undefined } | null) {
    expectedOrgId = (scope?.orgId ?? '').trim();
    expectedActorId = (scope?.actorId ?? '').trim();
  }
  function hasValidCsrf(): boolean {
    return Boolean(csrf) && expiresAt > Date.now() / 1000;
  }
  function accept(raw: string, version: number) {
    const body = parseWireJson(raw);
    if (version !== generation) throw new DOMException('Session changed', 'AbortError');
    if (!body || typeof body !== 'object' || !('csrfToken' in body) ||
        !('sessionId' in body) || typeof body.sessionId !== 'string' || !body.sessionId ||
        !('expiresAtEpochSeconds' in body) || typeof body.expiresAtEpochSeconds !== 'number' ||
        !Number.isSafeInteger(body.expiresAtEpochSeconds) || body.expiresAtEpochSeconds <= Date.now()/1000 ||
        typeof body.csrfToken !== 'string' || !body.csrfToken) throw new TypeError('Invalid BFF session');
    csrf = body.csrfToken;
    expiresAt = body.expiresAtEpochSeconds;
    blocked = 'none';
  }
  async function request(path: string, init: RequestInit = {}) {
    const url = new URL(path, location.origin);
    if (url.origin !== location.origin) {
      blocked = 'origin_misconfigured';
      throw new TypeError('Expected same-origin BFF');
    }
    const headers = new Headers(init.headers);
    const write = !['GET', 'HEAD'].includes(init.method?.toUpperCase() ?? 'GET');
    const isFreshLogin = url.pathname === '/api/v1/auth/bff/session' && headers.get('X-Aifina-Restore') !== '1';
    // Origin and Sec-Fetch-Site are UA-controlled. Never follow a redirect with a token.
    if (write && csrf && url.pathname !== '/api/v1/auth/bff/session')
      headers.set('X-Axioma-CSRF', csrf);
    if (!isFreshLogin && url.pathname !== '/api/v1/auth/bff/logout') {
      if (expectedOrgId && !headers.has('X-Aifina-Org-Id')) {
        headers.set('X-Aifina-Org-Id', expectedOrgId);
      }
      if (expectedActorId && !headers.has('X-Aifina-Actor-Id')) {
        headers.set('X-Aifina-Actor-Id', expectedActorId);
      }
    }
    headers.set('AiFina-Version', '2026-10-01');
    const sent = generation;
    try {
      const response = await fetchWithTimeout(path, {...init, headers, credentials:'same-origin',
        mode:'same-origin', redirect:'error', keepalive:write});
      if (sent !== generation && url.pathname !== '/api/v1/auth/bff/logout')
        throw new DOMException('Session changed', 'AbortError');
      if (write && sent === generation && url.pathname !== '/api/v1/auth/bff/logout')
        blocked = 'none';
      return response;
    } catch (error) {
      const kind = classifyBffFailure(error);
      if (sent === generation) {
        if (kind === 'reauth_required') {
          clear();
          blocked = 'reauth_required';
          expired();
        } else if (kind === 'origin_misconfigured') {
          blocked = 'origin_misconfigured';
        } else if (kind === 'csrf_rejected') {
          blocked = 'csrf_rejected';
        } else if (kind === 'permission_denied') {
          blocked = 'permission_denied';
        } else if (kind === 'unavailable' && url.pathname === '/api/v1/auth/bff/session') {
          blocked = 'unavailable';
        }
      }
      throw error;
    }
  }
  function auth() {
    return createClient<paths>({baseUrl:location.origin,
      fetch: req => request(req.url, {method:req.method, headers:req.headers, signal:req.signal})});
  }
  return {
    request,
    setExpectedScope,
    writeState(): { ready: boolean; blocked: BffWriteBlocked } {
      return { ready: hasValidCsrf() && blocked === 'none', blocked };
    },
    async login(bearer: string) {
      clear();
      const version = generation;
      const result = await auth().POST('/api/v1/auth/bff/session', {
        headers:{Authorization:'Bearer '+bearer}, parseAs:'text',
      });
      if (!isJsonContentType(result.response.headers.get('content-type')))
        throw HttpProblem.unexpectedContentType(result.response.status);
      accept(String(result.data), version);
    },
    clear,
    async restore(signal?: AbortSignal) {
      if (hasValidCsrf()) return;
      if (restoring) return restoring;
      const version = generation;
      const task = (async () => {
        const response = await request('/api/v1/auth/bff/session', {
          method:'POST', headers:{'X-Aifina-Restore':'1'}, ...(signal ? {signal} : {}),
        });
        if (!isJsonContentType(response.headers.get('content-type')))
          throw HttpProblem.unexpectedContentType(response.status);
        accept(await response.text(), version);
      })();
      restoring = task;
      try {
        await task;
      } finally {
        if (restoring === task) restoring = null;
      }
    },
    async logout() {
      const pending = request('/api/v1/auth/bff/logout', {method:'POST'});
      clear();
      const response = await pending;
      if (!isJsonContentType(response.headers.get('content-type')))
        throw HttpProblem.unexpectedContentType(response.status);
      const body = parseWireJson(await response.text());
      if (!body || typeof body !== 'object' || !('loggedOut' in body) || body.loggedOut !== true)
        throw new TypeError('Invalid logout acknowledgement');
    },
  };
}

export const bff = createBffClient(() =>
  window.dispatchEvent(new CustomEvent('aifina:session-expired', {detail: {reason: 'expired'}})),
);
