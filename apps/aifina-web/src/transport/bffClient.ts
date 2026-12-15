import createClient from 'openapi-fetch';
import type {paths} from '@api';
import {fetchWithTimeout, HttpProblem} from './http';
import {parseWireJson} from '../money/wireMoney';

export function createBffClient(expired: () => void) {
  let csrf = '';
  async function request(path: string, init: RequestInit = {}) {
    const url = new URL(path, location.origin);
    if (url.origin !== location.origin) throw new TypeError('Expected same-origin BFF');
    const headers = new Headers(init.headers);
    const write = !['GET', 'HEAD'].includes(init.method?.toUpperCase() ?? 'GET');
    // Origin and Sec-Fetch-Site are UA-controlled. Never follow a redirect with a token.
    if (write && csrf && url.pathname !== '/api/v1/auth/bff/session')
      headers.set('X-Axioma-CSRF', csrf);
    headers.set('AiFina-Version', '2026-10-01');
    const sent = csrf;
    try {
      return await fetchWithTimeout(path, {...init, headers, credentials:'same-origin',
        mode:'same-origin', redirect:'error', keepalive:write});
    } catch (error) {
      if (error instanceof HttpProblem && error.status === 401 && sent === csrf) {
        csrf = '';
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
      const result = await auth().POST('/api/v1/auth/bff/session', {
        headers:{Authorization:'Bearer '+bearer}, parseAs:'text',
      });
      // OpenAPI declares status 201 without content. Validate the live cookie response.
      const body = parseWireJson(String(result.data));
      if (!body || typeof body !== 'object' || !('csrfToken' in body) ||
          typeof body.csrfToken !== 'string' || !body.csrfToken) throw new TypeError('Missing CSRF');
      csrf = body.csrfToken;
    },
    async logout() {
      await auth().POST('/api/v1/auth/bff/logout');
      csrf = '';
    },
  };
}

export const bff = createBffClient(() => window.dispatchEvent(new Event('aifina:session-expired')));
