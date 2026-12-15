// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {createRouter, createMemoryHistory, RouterView} from 'vue-router';
import {themeplyPlugin} from '@themeply/vue';
import {afterEach, expect, it, vi} from 'vitest';
import {startSession} from './session';
import {createBffClient} from './bffClient';
import Shell from '../Shell.vue';

afterEach(() => vi.unstubAllGlobals());

it('retains the live money draft and full route across a BFF 401', async () => {
  const fetch = vi.fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(Response.json({csrfToken:'nonce-one'}, {status:201}))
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
