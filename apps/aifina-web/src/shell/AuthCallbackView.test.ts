// @vitest-environment happy-dom
import { createApp } from 'vue';
import { createMemoryHistory, createRouter, RouterView } from 'vue-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import AuthCallbackView from './AuthCallbackView.vue';
import { resetCallbackMemoryGuardForTests, saveReturnTarget } from '../transport/session';
import { HttpProblem } from '../transport/http';

afterEach(() => {
  document.body.innerHTML = '';
  sessionStorage.clear();
  resetCallbackMemoryGuardForTests();
  vi.unstubAllGlobals();
});

const TargetStub = { template: '<div data-test="target-screen">Document D Ready</div>' };
const EntryStub = { template: '<div data-test="entry-screen">Entry Gate</div>' };

describe('W04b AuthCallbackView one-time exchange and history scrub', () => {
  it('exchanges once, scrubs callback query params from history, and lands on preserved D', async () => {
    saveReturnTarget('/docs/primary/doc_01J00000000000000000000001');
    const exchange = vi.fn<(token: string) => Promise<void>>().mockResolvedValueOnce(undefined);
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/auth/callback', component: AuthCallbackView, props: { exchange } },
        { path: '/docs/primary/:id', component: TargetStub },
        { path: '/', component: EntryStub },
      ],
    });
    await router.push('/auth/callback?code=once_secret_tok&state=xyz');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router);
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-test="target-screen"]')).not.toBeNull());
      expect(exchange).toHaveBeenCalledTimes(1);
      expect(exchange).toHaveBeenCalledWith('once_secret_tok');
      expect(router.currentRoute.value.fullPath).toBe('/docs/primary/doc_01J00000000000000000000001');
      // Never persist the raw one-time token in sessionStorage.
      expect(JSON.stringify(sessionStorage)).not.toContain('once_secret_tok');
    } finally {
      app.unmount();
    }
  });

  it('does not repeat exchange when the same callback URL is opened or refreshed again', async () => {
    const exchange = vi.fn<(token: string) => Promise<void>>().mockResolvedValue(undefined);
    const probeUnauth = vi.fn().mockResolvedValue({ status: 'unauthenticated', requestId: '', code: '' });

    const runVisit = async () => {
      const router = createRouter({
        history: createMemoryHistory(),
        routes: [
          { path: '/auth/callback', component: AuthCallbackView, props: { exchange, probe: probeUnauth } },
          { path: '/', component: EntryStub },
        ],
      });
      await router.push('/auth/callback?code=replay_tok_123');
      const host = document.createElement('div');
      document.body.append(host);
      const app = createApp(RouterView).use(router);
      app.mount(host);
      return { router, host, app };
    };

    const first = await runVisit();
    try {
      await vi.waitFor(() => expect(first.host.querySelector('[data-test="entry-screen"]')).not.toBeNull());
      expect(exchange).toHaveBeenCalledTimes(1);
    } finally {
      first.app.unmount();
      first.host.remove();
    }

    const second = await runVisit();
    try {
      await vi.waitFor(() => expect(second.host.textContent).toContain('уже была обработана'));
      expect(exchange).toHaveBeenCalledTimes(1);
      expect(second.router.currentRoute.value.query).toEqual({});
      second.host.querySelector('button')?.click();
      await vi.waitFor(() => expect(second.host.querySelector('[data-test="entry-screen"]')).not.toBeNull());
    } finally {
      second.app.unmount();
      second.host.remove();
    }
  });

  it('restores existing session without exchange when refreshed after URL scrub', async () => {
    const exchange = vi.fn<(token: string) => Promise<void>>();
    const probeAuth = vi.fn().mockResolvedValue({ status: 'authenticated', requestId: '', code: '' });
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/auth/callback', component: AuthCallbackView, props: { exchange, probe: probeAuth } },
        { path: '/', component: EntryStub },
      ],
    });
    await router.push('/auth/callback');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router);
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[data-test="entry-screen"]')).not.toBeNull());
      expect(exchange).not.toHaveBeenCalled();
      expect(probeAuth).toHaveBeenCalledTimes(1);
    } finally {
      app.unmount();
    }
  });

  it('rejects open-redirect next targets and returns to entry on exchange failure without leaking token', async () => {
    const exchange = vi.fn<(token: string) => Promise<void>>().mockRejectedValueOnce(
      HttpProblem.unexpectedContentType(502, 'req_cb_fail'),
    );
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/auth/callback', component: AuthCallbackView, props: { exchange } },
        { path: '/', component: EntryStub },
      ],
    });
    await router.push('/auth/callback?code=bad_secret_tok&next=https://evil.example/pwn');
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(RouterView).use(router);
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).not.toBeNull());
      const text = host.textContent ?? '';
      expect(text).toContain('aifina.transport.unexpected_content_type');
      expect(text).toContain('req_cb_fail');
      expect(text).not.toContain('bad_secret_tok');
      expect(router.currentRoute.value.query).toEqual({});
      host.querySelector('button')?.click();
      await vi.waitFor(() => expect(host.querySelector('[data-test="entry-screen"]')).not.toBeNull());
    } finally {
      app.unmount();
    }
  });
});
