import { afterEach, describe, expect, it, vi } from 'vitest';
import { fetchWithTimeout } from './http';

function hangingFetch(): typeof fetch {
  return (_input, init) =>
    new Promise<Response>((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => reject(init.signal?.reason));
    });
}

describe('fetchWithTimeout', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('aborts a request that never answers', async () => {
    vi.stubGlobal('fetch', hangingFetch());
    await expect(fetchWithTimeout('/x', {}, 20)).rejects.toMatchObject({ name: 'TimeoutError' });
  });

  it('still honours the caller signal', async () => {
    vi.stubGlobal('fetch', hangingFetch());
    const controller = new AbortController();
    const pending = fetchWithTimeout('/x', { signal: controller.signal }, 60_000);
    controller.abort(new Error('cancelled by caller'));
    await expect(pending).rejects.toThrow('cancelled by caller');
  });

  it('takes retryability from a typed problem and status from HTTP', async () => {
    vi.stubGlobal('fetch', async () => Response.json({
      status: 200, code: 'axioma.storage.busy', detail: 'private', retryable: true,
    }, {status: 503}));
    await expect(fetchWithTimeout('/x')).rejects.toMatchObject({
      status: 503, message: 'axioma.storage.busy', retryable: true,
    });
    vi.stubGlobal('fetch', async () => Response.json({
      code: 'private data', retryable: 'true',
    }, {status: 502}));
    await expect(fetchWithTimeout('/x')).rejects.toMatchObject({message: 'HTTP 502', retryable: false});
  });

  it('passes the response through when it arrives in time', async () => {
    vi.stubGlobal('fetch', async () => new Response('ok'));
    const res = await fetchWithTimeout('/x', {}, 1_000);
    expect(await res.text()).toBe('ok');
  });
});
