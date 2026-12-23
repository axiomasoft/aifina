// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {createRouter, createMemoryHistory, RouterView} from 'vue-router';
import {themeplyPlugin} from '@themeply/vue';
import {afterEach, expect, it, vi} from 'vitest';
import {startSession} from './session';
import {classifyBffFailure, createBffClient} from './bffClient';
import Shell from '../Shell.vue';

afterEach(() => vi.unstubAllGlobals());

it('retains the live money draft and full route across a BFF 401', async () => {
  const fetch = vi.fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(Response.json({sessionId:'session-test',expiresAtEpochSeconds:4102444800,csrfToken:'nonce-one'}, {status:201}))
    .mockResolvedValueOnce(Response.json({active:null,destinations:[]}))
    .mockResolvedValueOnce(Response.json({status:401,code:'aifina.auth.unauthenticated'},
      {status:401,headers:{'Content-Type':'application/problem+json'}}));
  vi.stubGlobal('fetch',fetch);
  const writes=vi.spyOn(Storage.prototype,'setItem');
  await startSession('exchange-only');
  expect(fetch.mock.calls[0]?.[0]).toBe(location.origin+'/api/v1/auth/bff/session');
  expect(new Headers(fetch.mock.calls[0]?.[1]?.headers).get('Authorization')).toBe('Bearer exchange-only');
  const router = createRouter({history:createMemoryHistory(),
    routes:[{path:'/ledger',component:Shell}]});
  await router.push('/ledger?book=MGMT#draft');
  const host = document.createElement('div');
  const app = createApp(RouterView).use(router).use(themeplyPlugin,{storageKey:null});
  app.component('UButton',{template:'<button><slot/></button>'});
  app.mount(host);
  try {
    Array.from(host.querySelectorAll('button')).find(b=>b.textContent==='Account card')!.click();
    await nextTick();
    const input=host.querySelector('input')!;
    input.value='9007199254740993';
    input.dispatchEvent(new Event('input'));
    await nextTick();
    input.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter'}));
    await vi.waitFor(()=>expect(host.textContent).toContain('aifina.auth.unauthenticated'));
    expect(host.textContent).toContain('Сессия истекла');
    expect(host.querySelector('input')?.value).toBe('9007199254740993');
    expect(router.currentRoute.value.fullPath).toBe('/ledger?book=MGMT#draft');
    const [url,init]=fetch.mock.calls[2]!;
    expect(url).toBe('/api/v1/ui/form-preview');
    expect(init).toMatchObject({method:'POST',credentials:'same-origin',mode:'same-origin',
      keepalive:true,redirect:'error'});
    const headers=new Headers(init?.headers);
    expect(headers.get('X-Axioma-CSRF')).toBe('nonce-one');
    expect(headers.has('Authorization')).toBe(false);
    expect(JSON.stringify(writes.mock.calls)).not.toMatch(/exchange-only|nonce-one/);
  } finally {app.unmount(); writes.mockRestore();}
});

it('preserves the RFC 9457 error and refuses off-origin requests', async () => {
  const expired=vi.fn();
  const client=createBffClient(expired);
  const fetch=vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(Response.json(
    {status:403,code:'aifina.auth.csrf_rejected'},{status:403,headers:{'Content-Type':'application/problem+json'}}));
  vi.stubGlobal('fetch',fetch);
  await expect(client.logout()).rejects.toMatchObject({status:403,code:'aifina.auth.csrf_rejected'});
  await expect(client.request('//other.example/')).rejects.toThrow('Expected same-origin BFF');
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(expired).not.toHaveBeenCalled();
});
it('restores CSRF in memory and clears it even when logout loses its reply', async () => {
  const client=createBffClient(vi.fn());
  const fetch=vi.fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(Response.json({sessionId:'test',expiresAtEpochSeconds:4102444800,csrfToken:'restored'}))
    .mockRejectedValueOnce(new TypeError('offline'))
    .mockResolvedValueOnce(Response.json({}));
  vi.stubGlobal('fetch',fetch);
  await client.restore();
  await expect(client.logout()).rejects.toThrow('offline');
  await client.request('/write',{method:'POST'});
  const header=(index:number)=>new Headers(fetch.mock.calls[index]?.[1]?.headers);
  expect(header(0).get('X-Aifina-Restore')).toBe('1');
  expect(header(1).get('X-Axioma-CSRF')).toBe('restored');
  expect(header(2).has('X-Axioma-CSRF')).toBe(false);
});

it('does not restore a delayed session after logout', async () => {
  const client=createBffClient(vi.fn());
  let reply!: (r:Response)=>void;
  const fetch=vi.fn<typeof globalThis.fetch>()
    .mockImplementationOnce(()=>new Promise(resolve=>{reply=resolve;}))
    .mockResolvedValueOnce(Response.json({loggedOut:true}));
  vi.stubGlobal('fetch',fetch);
  const old=client.restore();
  await client.logout();
  reply(Response.json({sessionId:'test',expiresAtEpochSeconds:4102444800,csrfToken:'old'}));
  await expect(old).rejects.toMatchObject({name:'AbortError'});
});

it('rejects a gateway HTML fallback as logout acknowledgement', async () => {
  const client = createBffClient(vi.fn());
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('<html></html>', {
    headers:{'Content-Type':'text/html'},
  })));
  await expect(client.logout()).rejects.toMatchObject({code:'aifina.transport.unexpected_content_type'});
});

it('discards a workspace response from before logout', async () => {
  const client = createBffClient(vi.fn());
  let reply!: (r:Response)=>void;
  vi.stubGlobal('fetch', vi.fn<typeof globalThis.fetch>()
    .mockImplementationOnce(()=>new Promise(resolve=>{reply=resolve;}))
    .mockResolvedValueOnce(Response.json({loggedOut:true})));
  const old = client.request('/api/v1/ui/shell');
  await client.logout();
  reply(Response.json({destinations:[]}));
  await expect(old).rejects.toMatchObject({name:'AbortError'});
});

it('rejects restoration from a non-JSON gateway response', async () => {
  const client = createBffClient(vi.fn());
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('{}')));
  await expect(client.restore()).rejects.toMatchObject({code:'aifina.transport.unexpected_content_type'});
});

it('deduplicates concurrent restore calls and preserves Idempotency-Key without blind retries on write', async () => {
  const expired = vi.fn();
  const client = createBffClient(expired);
  const fetch = vi.fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(Response.json({sessionId:'s1',expiresAtEpochSeconds:4102444800,csrfToken:'csrf-r2'}))
    .mockResolvedValueOnce(Response.json({data:{revision:2}}, {status:200}));
  vi.stubGlobal('fetch', fetch);
  await Promise.all([client.restore(), client.restore()]);
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(client.writeState()).toEqual({ready:true, blocked:'none'});
  await client.request('/api/v1/docs/primary/doc_1', {
    method:'POST',
    headers:{'Idempotency-Key':'idem-doc-1-rev-1'},
    body:'{}',
  });
  expect(fetch).toHaveBeenCalledTimes(2);
  const writeHeaders = new Headers(fetch.mock.calls[1]?.[1]?.headers);
  expect(writeHeaders.get('X-Axioma-CSRF')).toBe('csrf-r2');
  expect(writeHeaders.get('Idempotency-Key')).toBe('idem-doc-1-rev-1');
  expect(expired).not.toHaveBeenCalled();
});

it('distinguishes reauth (401), role denial (403), origin mismatch (csrf_rejected/off-origin) and keeps reads alive on 403', async () => {
  const expired = vi.fn();
  const client = createBffClient(expired);
  const fetch = vi.fn<typeof globalThis.fetch>()
    // Initial restore on replica 1 succeeds.
    .mockResolvedValueOnce(Response.json({sessionId:'s1',expiresAtEpochSeconds:4102444800,csrfToken:'csrf-1'}))
    // Role denial on write does NOT expire session and does NOT retry.
    .mockResolvedValueOnce(Response.json({code:'aifina.auth.permission_denied'}, {status:403, headers:{'Content-Type':'application/problem+json'}}))
    // GET read still works after 403.
    .mockResolvedValueOnce(Response.json({id:'doc_1'}))
    // Misconfigured Origin/CSRF on write returns csrf_rejected without expiring session.
    .mockResolvedValueOnce(Response.json({code:'aifina.auth.csrf_rejected'}, {status:403, headers:{'Content-Type':'application/problem+json'}}))
    // GET read still works after misconfigured Origin.
    .mockResolvedValueOnce(Response.json({id:'doc_1'}))
    // Restored configuration re-enables write.
    .mockResolvedValueOnce(Response.json({data:{revision:2}}))
    // 401 requires reauth and clears CSRF.
    .mockResolvedValueOnce(Response.json({code:'aifina.auth.unauthenticated'}, {status:401, headers:{'Content-Type':'application/problem+json'}}));
  vi.stubGlobal('fetch', fetch);

  await client.restore();
  const errRole = await client.request('/api/v1/docs/primary/doc_1/post', {method:'POST'}).catch((e:unknown)=>e);
  expect(classifyBffFailure(errRole)).toBe('permission_denied');
  expect(client.writeState()).toEqual({ready:false, blocked:'permission_denied'});
  expect(expired).not.toHaveBeenCalled();

  await client.request('/api/v1/ui/shell');

  const errOrigin = await client.request('/api/v1/docs/primary/doc_1/post', {method:'POST'}).catch((e:unknown)=>e);
  expect(classifyBffFailure(errOrigin)).toBe('origin_misconfigured');
  expect(client.writeState()).toEqual({ready:false, blocked:'origin_misconfigured'});
  expect(expired).not.toHaveBeenCalled();

  await client.request('/api/v1/ui/shell');

  // Off-origin call is rejected locally without touching fetch.
  const callsBeforeOffOrigin = fetch.mock.calls.length;
  const errOff = await client.request('https://evil.example/api/v1/docs').catch((e:unknown)=>e);
  expect(classifyBffFailure(errOff)).toBe('origin_misconfigured');
  expect(fetch).toHaveBeenCalledTimes(callsBeforeOffOrigin);

  // After configuration is fixed, explicit write succeeds with the CSRF header still intact.
  await client.request('/api/v1/docs/primary/doc_1/post', {method:'POST'});
  expect(new Headers(fetch.mock.calls[5]?.[1]?.headers).get('X-Axioma-CSRF')).toBe('csrf-1');
  expect(client.writeState()).toEqual({ready:true, blocked:'none'});

  // 401 triggers reauth and clears CSRF.
  const err401 = await client.request('/api/v1/docs/primary/doc_1/post', {method:'POST'}).catch((e:unknown)=>e);
  expect(classifyBffFailure(err401)).toBe('reauth_required');
  expect(client.writeState()).toEqual({ready:false, blocked:'reauth_required'});
  expect(expired).toHaveBeenCalledTimes(1);
});

it('re-restores CSRF if cached expiry elapsed and never retries writes on 503', async () => {
  vi.useFakeTimers();
  try {
    const nowSec = Math.floor(Date.now() / 1000);
    const client = createBffClient(vi.fn());
    const fetch = vi.fn<typeof globalThis.fetch>()
      .mockResolvedValueOnce(Response.json({sessionId:'s1',expiresAtEpochSeconds:nowSec + 10,csrfToken:'short'}))
      .mockResolvedValueOnce(Response.json({sessionId:'s1',expiresAtEpochSeconds:nowSec + 3600,csrfToken:'renewed'}))
      .mockResolvedValueOnce(Response.json({code:'aifina.infra.upstream_unavailable'}, {status:503, headers:{'Content-Type':'application/problem+json'}}));
    vi.stubGlobal('fetch', fetch);

    await client.restore();
    await client.restore();
    expect(fetch).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(11_000);
    await client.restore();
    expect(fetch).toHaveBeenCalledTimes(2);

    const err503 = await client.request('/api/v1/docs/primary/doc_1/post', {method:'POST'}).catch((e:unknown)=>e);
    expect(classifyBffFailure(err503)).toBe('unavailable');
    expect(fetch).toHaveBeenCalledTimes(3);
    expect(new Headers(fetch.mock.calls[2]?.[1]?.headers).get('X-Axioma-CSRF')).toBe('renewed');
  } finally {
    vi.useRealTimers();
  }
});
