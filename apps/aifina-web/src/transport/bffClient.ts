import createClient from 'openapi-fetch';
import type {paths} from '@api';
import {fetchWithTimeout, HttpProblem, isJsonContentType} from './http';
import {parseWireJson} from '../money/wireMoney';

export function createBffClient(expired: () => void) {
  let csrf = '';
  let generation = 0;
  function clear() {
    generation++;
    csrf = '';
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
  }
  async function request(path: string, init: RequestInit = {}) {
    const url = new URL(path, location.origin);
    if (url.origin !== location.origin) throw new TypeError('Expected same-origin BFF');
    const headers = new Headers(init.headers);
    const write = !['GET', 'HEAD'].includes(init.method?.toUpperCase() ?? 'GET');
    // Origin and Sec-Fetch-Site are UA-controlled. Never follow a redirect with a token.
    if (write && csrf && url.pathname !== '/api/v1/auth/bff/session')
      headers.set('X-Axioma-CSRF', csrf);
    headers.set('AiFina-Version', '2026-10-01');
    const sent = generation;
    try {
      const response = await fetchWithTimeout(path, {...init, headers, credentials:'same-origin',
        mode:'same-origin', redirect:'error', keepalive:write});
      if (sent !== generation && url.pathname !== '/api/v1/auth/bff/logout')
        throw new DOMException('Session changed', 'AbortError');
      return response;
    } catch (error) {
      if (error instanceof HttpProblem && error.status === 401 && sent === generation) {
        clear();
        expired();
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
      if (csrf) return;
      const version = generation;
      const response = await request('/api/v1/auth/bff/session', {
        method:'POST', headers:{'X-Aifina-Restore':'1'}, ...(signal ? {signal} : {}),
      });
      if (!isJsonContentType(response.headers.get('content-type')))
        throw HttpProblem.unexpectedContentType(response.status);
      accept(await response.text(), version);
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

export const bff = createBffClient(() => window.dispatchEvent(new Event('aifina:session-expired')));
