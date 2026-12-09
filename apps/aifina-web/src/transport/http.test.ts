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

  it('passes the response through when it arrives in time', async () => {
    vi.stubGlobal('fetch', async () => new Response('ok'));
    const res = await fetchWithTimeout('/x', {}, 1_000);
    expect(await res.text()).toBe('ok');
  });
});
