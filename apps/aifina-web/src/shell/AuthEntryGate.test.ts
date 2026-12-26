// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { createMemoryHistory, createRouter, RouterView } from 'vue-router';
import { themeplyPlugin } from '@themeply/vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AuthEntryGate from './AuthEntryGate.vue';
import {
  isValidShellPayload,
  probeActiveSession,
  readPortalEntryConfig,
  readReturnTarget,
  resolveTargetForInstance,
  sanitizePortalUrl,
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

  it('rejects org-less document deep links, malformed empty JSON shell, and distinguishes 403 forbidden from empty', async () => {
    expect(resolveTargetForInstance('/docs/primary/doc_01J', INSTANCES[1]!).ok).toBe(false);
    expect(resolveTargetForInstance('/docs/primary/doc_01J', INSTANCES[1]!, INSTANCES[1]!.orgId).ok).toBe(true);
    expect(isValidShellPayload({})).toBe(false);
    expect(isValidShellPayload({ active: null, destinations: [] })).toBe(true);

    const fetchMock = vi.fn<typeof globalThis.fetch>()
      .mockResolvedValueOnce(Response.json({}, { status: 200, headers: { 'X-Request-Id': 'req_empty_obj' } }))
      .mockResolvedValueOnce(Response.json(
        { status: 403, code: 'aifina.auth.permission_denied' },
        { status: 403, headers: { 'Content-Type': 'application/problem+json', 'X-Request-Id': 'req_403' } },
      ));
    vi.stubGlobal('fetch', fetchMock);

    const emptyObjRes = await probeActiveSession();
    expect(emptyObjRes.status).toBe('error');
    expect(emptyObjRes.code).toBe('aifina.transport.invalid_shell_payload');
    expect(emptyObjRes.requestId).toBe('req_empty_obj');

    const forbiddenRes = await probeActiveSession();
    expect(forbiddenRes.status).toBe('forbidden');
    expect(forbiddenRes.code).toBe('aifina.auth.permission_denied');
    expect(forbiddenRes.requestId).toBe('req_403');
  });

  it('requires provider confirmation matching orgId before mounting Shell and shows forbidden distinctly', async () => {
    const confirmInstance = vi.fn()
      .mockResolvedValueOnce({ status: 'authenticated', orgId: INSTANCES[0]!.orgId, requestId: 'req_wrong_org', code: '' })
      .mockResolvedValueOnce({ status: 'forbidden', requestId: 'req_denied', code: 'aifina.auth.permission_denied' });
    const onSelect = vi.fn();
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{
        path: '/:pathMatch(.*)*',
        component: AuthEntryGate,
        props: {
          instances: INSTANCES,
          initialTarget: '/home',
          confirmInstance,
          onSelectInstance: onSelect,
        },
      }],
    });
    await router.push('/home');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router).use(themeplyPlugin, { storageKey: null });
    app.component('UButton', { template: '<button><slot/></button>' });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Выберите установку'));
      // Choose Company B while provider confirms Company A -> blocked!
      (host.querySelectorAll('.instance-list button')[1] as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain('не подтвердил выбранную компанию'));
      expect(host.querySelector('header')).toBeNull();
      expect(onSelect).not.toHaveBeenCalled();

      // Choose Company B and provider returns 403 -> distinct forbidden view with return to list!
      (host.querySelectorAll('.instance-list button')[1] as HTMLButtonElement).click();
      await vi.waitFor(() => expect(host.querySelector('[data-af-forbidden="1"]')).not.toBeNull());
      expect(host.textContent).toContain('Недостаточно прав доступа');
      expect(host.textContent).not.toContain('Это не ошибка подключения.');
      expect(host.querySelector('header')).toBeNull();
      expect(onSelect).not.toHaveBeenCalled();

      const backBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.includes('К списку установок'));
      backBtn?.click();
      await nextTick();
      expect(host.textContent).toContain('Выберите установку');
    } finally {
      app.unmount();
    }
  });

  it('reads CSP-safe portal entry config from meta tags and rejects unsafe URLs', () => {
    expect(sanitizePortalUrl('javascript:alert(1)')).toBe('');
    expect(sanitizePortalUrl('//evil.example/login')).toBe('');
    expect(sanitizePortalUrl('http://evil.example/login')).toBe('');
    expect(sanitizePortalUrl('/portal/login')).toBe('/portal/login');
    expect(sanitizePortalUrl('https://portal.aifina.ru/login')).toBe('https://portal.aifina.ru/login');

    const m1 = document.createElement('meta');
    m1.name = 'aifina-login-url';
    m1.content = 'https://portal.aifina.ru/login';
    const m2 = document.createElement('meta');
    m2.name = 'aifina-register-url';
    m2.content = 'javascript:bad()';
    const m3 = document.createElement('meta');
    m3.name = 'aifina-instances-url';
    m3.content = '/api/v1/auth/instances';
    document.head.append(m1, m2, m3);
    try {
      const cfg = readPortalEntryConfig();
      expect(cfg).toEqual({
        loginUrl: 'https://portal.aifina.ru/login',
        registerUrl: '',
        instancesUrl: '/api/v1/auth/instances',
      });
    } finally {
      m1.remove();
      m2.remove();
      m3.remove();
    }
  });

  it('exposes offline local help and safe support ref on initial 503/network failure and recovers after retry (L16B-01)', async () => {
    const fetchMock = vi.fn<typeof globalThis.fetch>()
      .mockResolvedValueOnce(
        Response.json(
          { status: 503, code: 'aifina.infra.upstream_unavailable', detail: 'секрет-документа-991' },
          { status: 503, headers: { 'Content-Type': 'application/problem+json', 'X-Request-Id': 'req_entry_503' } },
        ),
      )
      .mockRejectedValueOnce(new TypeError('Failed to fetch'))
      .mockResolvedValueOnce(
        Response.json(
          {
            active: { role: 'owner', screenKey: 'studio.owner_cockpit', title: 'Владелец', navSections: ['cockpit'] },
            destinations: [{ role: 'owner', screenKey: 'studio.owner_cockpit', title: 'Владелец', navSections: ['cockpit'] }],
            orgId: INSTANCES[0]!.orgId,
          },
          { status: 200, headers: { 'Content-Type': 'application/json', 'X-Request-Id': 'req_entry_ok' } },
        ),
      )
      .mockResolvedValueOnce(
        Response.json({ csrfToken: 't_ok' }, { status: 200, headers: { 'Content-Type': 'application/json' } }),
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
    app.component('UButton', { template: '<button><slot/></button>' });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.textContent).toContain('Ошибка подключения к службе'));
      expect(host.querySelector('[data-af-support-ref]')?.textContent).toContain('req_entry_503');
      expect(host.textContent).not.toContain('секрет-документа-991');
      expect(host.querySelector('header')).toBeNull();

      // Open local help without extra network requests.
      const callsBeforeHelp = fetchMock.mock.calls.length;
      const helpBtn = host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!;
      expect(helpBtn).toBeTruthy();
      helpBtn.click();
      await nextTick();
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();
      expect(host.querySelector('[data-af-help-support-ref]')?.textContent).toContain('req_entry_503');
      expect(host.querySelectorAll('[data-af-help-list] li')).toHaveLength(5);
      expect(fetchMock).toHaveBeenCalledTimes(callsBeforeHelp);

      // Escape closes help and restores focus to trigger.
      window.dispatchEvent(new KeyboardEvent('keydown', { code: 'Escape' }));
      await nextTick();
      expect(host.querySelector('[data-af-local-help]')).toBeNull();
      expect(document.activeElement).toBe(helpBtn);

      // Retry hits network drop -> help remains available with zero extra requests.
      const retryBtn = [...host.querySelectorAll('button')].find(b => b.textContent?.trim() === 'Повторить')!;
      retryBtn.click();
      await vi.waitFor(() => expect(host.textContent).toContain('aifina.transport.network_error'));
      const callsAfterFail = fetchMock.mock.calls.length;
      host.querySelector<HTMLButtonElement>('[data-af-error-help-btn]')!.click();
      await nextTick();
      expect(host.querySelector('[data-af-local-help]')).toBeTruthy();
      expect(fetchMock).toHaveBeenCalledTimes(callsAfterFail);

      // Retry succeeds -> enters Shell cleanly.
      const retryBtn2 = [...host.querySelectorAll('button')].find(b => b.textContent?.trim() === 'Повторить')!;
      retryBtn2.click();
      await vi.waitFor(() => expect(host.querySelector('header')).toBeTruthy());
    } finally {
      app.unmount();
    }
  });
});
