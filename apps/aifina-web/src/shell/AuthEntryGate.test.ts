// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { createMemoryHistory, createRouter, RouterView } from 'vue-router';
import { themeplyPlugin } from '@themeply/vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AuthEntryGate from './AuthEntryGate.vue';
import {
  readReturnTarget,
  resolveTargetForInstance,
  sanitizeReturnTarget,
  type InstanceOption,
} from '../transport/session';

afterEach(() => {
  document.body.innerHTML = '';
  sessionStorage.clear();
  vi.unstubAllGlobals();
});

const INSTANCES: InstanceOption[] = [
  { id: 'inst_a', title: 'Компания А', orgId: 'org_01J00000000000000000000001' },
  { id: 'inst_b', title: 'Компания Б', orgId: 'org_01J00000000000000000000002', homePath: '/home' },
];

describe('W04a AuthEntryGate and session target safety', () => {
  it('sanitizes return targets and blocks open redirects and callback loops', () => {
    expect(sanitizeReturnTarget('/docs/primary/doc_01J?tab=lines#a')).toBe('/docs/primary/doc_01J?tab=lines#a');
    expect(sanitizeReturnTarget('//evil.example/steal')).toBe('/');
    expect(sanitizeReturnTarget('https://evil.example/')).toBe('/');
    expect(sanitizeReturnTarget('/auth/callback?code=1')).toBe('/');
    expect(sanitizeReturnTarget('/ok\r\nSet-Cookie: bad')).toBe('/');
  });

  it('shows login state on 401 without mounting Shell or losing deep-link D', async () => {
    const fetchMock = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(
      Response.json(
        { status: 401, code: 'aifina.auth.unauthenticated' },
        { status: 401, headers: { 'Content-Type': 'application/problem+json', 'X-Request-Id': 'req_401' } },
      ),
    );
    vi.stubGlobal('fetch', fetchMock);
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{ path: '/:pathMatch(.*)*', component: AuthEntryGate, props: { registerUrl: '/register' } }],
    });
    await router.push('/docs/primary/doc_01J00000000000000000000001');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, { storageKey: null });
    app.component('UButton', { template: '<button><slot/></button>' });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Вход в AiFina'));
      expect(host.querySelector('header')).toBeNull();
      expect(host.textContent).toContain('aifina.auth.unauthenticated');
      expect(host.querySelector('a[href="/register"]')).not.toBeNull();
      expect(readReturnTarget()).toBe('/docs/primary/doc_01J00000000000000000000001');
      expect(fetchMock).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('rejects incompatible deep-link target across instances and supports cancel without mounting previous company', async () => {
    expect(resolveTargetForInstance('/docs/primary/d1?org=org_01J00000000000000000000001', INSTANCES[1]!).ok).toBe(false);
    expect(resolveTargetForInstance('/docs/primary/d1?org=org_01J00000000000000000000001', INSTANCES[0]!).ok).toBe(true);

    const onSelect = vi.fn();
    const onCancel = vi.fn();
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          instances: INSTANCES,
          initialTarget: '/docs/primary/d1?org=org_01J00000000000000000000001',
          onSelectInstance: onSelect,
          onCancelSelection: onCancel,
        },
      }],
    });
    await router.push('/docs/primary/d1?org=org_01J00000000000000000000001');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, { storageKey: null });
    app.component('UButton', { template: '<button><slot/></button>' });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Выберите установку'));
      const openButtons = [...host.querySelectorAll('.instance-list button')];
      // Select Company B while target belongs to Company A -> blocked!
      (openButtons[1] as HTMLButtonElement).click();
      await nextTick();
      expect(host.querySelector('[role="alert"]')?.textContent).toContain('другой компании');
      expect(host.querySelector('header')).toBeNull();
      expect(onSelect).not.toHaveBeenCalled();

      // Cancel returns to list cleanly without mounting either company.
      const cancelBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.trim() === 'Отмена');
      cancelBtn?.click();
      await nextTick();
      expect(onCancel).toHaveBeenCalledTimes(1);
      expect(host.textContent).toContain('Выберите установку');
      expect(host.querySelector('[role="alert"]')).toBeNull();
      expect(host.querySelector('header')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('distinguishes empty firm/list from connection error and shows registration path', async () => {
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{ path: '/:pathMatch(.*)*', component: AuthEntryGate, props: { instances: [], registerUrl: '/signup' } }],
    });
    await router.push('/');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, { storageKey: null });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Доступных установок или разделов пока нет'));
      expect(host.textContent).toContain('Это не ошибка подключения.');
      expect(host.querySelector('[role="alert"]')).toBeNull();
      expect(host.querySelector('a[href="/signup"]')).not.toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('shows service error on HTML shell response distinct from empty and login', async () => {
    const fetchMock = vi.fn<typeof globalThis.fetch>().mockResolvedValueOnce(
      new Response('<!doctype html>', { status: 200, headers: { 'Content-Type': 'text/html', 'X-Request-Id': 'req_html' } }),
    );
    vi.stubGlobal('fetch', fetchMock);
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{ path: '/:pathMatch(.*)*', component: AuthEntryGate }],
    });
    await router.push('/');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, { storageKey: null });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Ошибка подключения к службе'));
      expect(host.textContent).toContain('aifina.transport.unexpected_content_type');
      expect(host.textContent).toContain('req_html');
      expect(host.textContent).not.toContain('Вход в AiFina');
      expect(host.textContent).not.toContain('Доступных установок');
    } finally {
      app.unmount();
    }
  });
});
