// @vitest-environment happy-dom
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createApp, nextTick } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { installBootGuard, markAppMounted } from './bootGuard';
import AfPersonaShell from './shell/AfPersonaShell.vue';
import { personaTransport } from './shell/personaTransport';
import { parsePrefixedUlid, type UiSchemaV2 } from './transport/apiClient';

afterEach(() => {
  document.body.innerHTML = '<div id="root"></div>';
  sessionStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const schemaJson: UiSchemaV2 = {
  schemaId: 'detail',
  schemaVersion: 'aifina.ui/v2',
  entityRef: 'doc',
  revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
  title: 'Документ D',
  brandOklch: ['0', '0', '0'],
  root: { component: 'AfPage', id: 'page' },
};

describe('W02 pre-Vue boot guard and HTML-instead-of-JSON shell handling', () => {
  it('shows accessible error with reference code on pre-mount script failure without auto-reload', () => {
    const reload = vi.fn();
    const dispose = installBootGuard({ reload, watchdogMs: 0 });
    try {
      const script = document.createElement('script');
      script.setAttribute('src', '/assets/app-missing.js');
      const evt = new Event('error');
      Object.defineProperty(evt, 'target', { value: script });
      window.dispatchEvent(evt);

      const alert = document.querySelector('[role="alert"]');
      expect(alert).not.toBeNull();
      expect(alert?.textContent).toContain('Не удалось загрузить ресурсы приложения');
      expect(alert?.textContent).toContain('Не удалось загрузить исполняемый файл интерфейса.');
      expect(alert?.textContent).toMatch(/Код обращения:\s*boot_[a-z0-9]+_[0-9a-f]{8}/);
      expect(reload).not.toHaveBeenCalled();

      const retryBtn = alert?.querySelector('button');
      expect(retryBtn?.textContent).toBe('Повторить загрузку');
      retryBtn?.click();
      expect(reload).toHaveBeenCalledTimes(1);
    } finally {
      dispose();
    }
  });

  it('classifies stylesheet and dictionary link errors before Vue mounts', () => {
    const dispose = installBootGuard({ reload: vi.fn(), watchdogMs: 0 });
    try {
      const dictLink = document.createElement('link');
      dictLink.setAttribute('rel', 'preload');
      dictLink.setAttribute('href', '/assets/ru-dict.json');
      const evt = new Event('error');
      Object.defineProperty(evt, 'target', { value: dictLink });
      window.dispatchEvent(evt);

      const alert = document.querySelector('[role="alert"]');
      expect(alert?.getAttribute('data-af-boot-kind')).toBe('dictionary');
      expect(alert?.textContent).toContain('Не удалось загрузить словарь интерфейса.');
    } finally {
      dispose();
    }
  });

  it('handles vite:preloadError, preserves deep-link D, and guards against reload loops', () => {
    window.history.replaceState(null, '', '/docs/primary/doc_01J00000000000000000000001?tab=lines#top');
    const reload = vi.fn();
    const dispose = installBootGuard({ reload, watchdogMs: 0 });
    try {
      const preloadErr = new Event('vite:preloadError', { cancelable: true });
      window.dispatchEvent(preloadErr);
      expect(preloadErr.defaultPrevented).toBe(true);
      expect(reload).not.toHaveBeenCalled();

      const alert = document.querySelector('[role="alert"]');
      expect(alert?.getAttribute('data-af-boot-kind')).toBe('chunk');
      alert?.querySelector('button')?.click();
      expect(reload).toHaveBeenCalledWith('/docs/primary/doc_01J00000000000000000000001?tab=lines#top');

      // Second failure on same target increments retry counter and warns about version skew.
      dispose();
      const dispose2 = installBootGuard({ reload, watchdogMs: 0 });
      try {
        window.dispatchEvent(new Event('vite:preloadError', { cancelable: true }));
        const alert2 = document.querySelector('[role="alert"]');
        alert2?.querySelector('button')?.click();
      } finally {
        dispose2();
      }
      const dispose3 = installBootGuard({ reload, watchdogMs: 0 });
      try {
        window.dispatchEvent(new Event('vite:preloadError', { cancelable: true }));
        expect(document.querySelector('[role="alert"]')?.textContent).toContain('несовместимые версии файлов');
      } finally {
        dispose3();
      }
    } finally {
      dispose();
      window.history.replaceState(null, '', '/');
    }
  });

  it('preserves live draft inside #root when a lazy chunk fails after mount', () => {
    const root = document.getElementById('root')!;
    const input = document.createElement('input');
    input.value = '340,50';
    root.append(input);
    markAppMounted();

    const dispose = installBootGuard({ reload: vi.fn(), watchdogMs: 0 });
    try {
      window.dispatchEvent(new Event('vite:preloadError', { cancelable: true }));
      const alert = document.querySelector('[data-af-boot-fallback="post-mount"]');
      expect(alert).not.toBeNull();
      expect(root.querySelector('input')?.value).toBe('340,50');
    } finally {
      dispose();
    }
  });

  it('triggers watchdog fallback only when app does not mount in time', () => {
    vi.useFakeTimers();
    const dispose = installBootGuard({ reload: vi.fn(), watchdogMs: 500 });
    try {
      vi.advanceTimersByTime(499);
      expect(document.querySelector('[role="alert"]')).toBeNull();
      vi.advanceTimersByTime(2);
      expect(document.querySelector('[role="alert"]')?.getAttribute('data-af-boot-kind')).toBe('script');
    } finally {
      dispose();
    }
  });

  it('reports service connection error on HTML instead of JSON shell and recovers on retry', async () => {
    const destination = {
      role: 'chief_accountant',
      title: 'Chief Accountant Workbench',
      screenKey: 'studio.chief_workbench',
      navSections: ['docs'],
    };
    const fetchMock = vi.fn<typeof globalThis.fetch>()
      .mockResolvedValueOnce(new Response('<!doctype html><html></html>', {
        status: 200,
        headers: {
          'Content-Type': 'text/html; charset=utf-8',
          'X-Request-Id': 'req_html_shell_01',
        },
      }))
      .mockResolvedValueOnce(Response.json({ active: destination, destinations: [destination] }))
      .mockResolvedValueOnce(Response.json({
        screen: { document: { schemaJson }, bindings: {} },
        drafts: [],
      }));
    vi.stubGlobal('fetch', fetchMock);

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, { api: personaTransport });
    app.mount(host);
    try {
      await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).not.toBeNull());
      const alertText = host.querySelector('[role="alert"]')?.textContent ?? '';
      expect(alertText).toContain('Ошибка подключения к службе');
      expect(alertText).toContain('aifina.transport.unexpected_content_type');
      expect(alertText).toContain('req_html_shell_01');

      const retryBtn = [...host.querySelectorAll('button')].find(b => b.textContent === 'Повторить');
      expect(retryBtn).toBeDefined();
      retryBtn!.click();
      await nextTick();
      await vi.waitFor(() => expect(host.querySelectorAll('.rail button')).toHaveLength(1));
      expect(host.querySelector('[role="alert"]')).toBeNull();
      expect(fetchMock).toHaveBeenCalledTimes(3);
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('strips one-time auth params from saved boot target and reload URL on callback failure', () => {
    window.history.replaceState(
      null,
      '',
      '/auth/callback?code=once_secret_tok&state=xyz&bearer=leak_me&next=%2Fdocs%2Fprimary%2Fdoc_01J%3Ftab%3Dlines%26code%3Dnested_secret#access_token=frag_secret',
    );
    const reload = vi.fn();
    const dispose = installBootGuard({ reload, watchdogMs: 0 });
    try {
      const script = document.createElement('script');
      script.setAttribute('src', '/assets/app-missing.js');
      const evt = new Event('error');
      Object.defineProperty(evt, 'target', { value: script });
      window.dispatchEvent(evt);

      document.querySelector('[role="alert"] button')?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      const saved = sessionStorage.getItem('aifina:boot-target') ?? '';
      expect(saved).toBe('/auth/callback?next=%2Fdocs%2Fprimary%2Fdoc_01J%3Ftab%3Dlines');
      expect(saved).not.toContain('once_secret_tok');
      expect(saved).not.toContain('leak_me');
      expect(saved).not.toContain('nested_secret');
      expect(saved).not.toContain('frag_secret');
      expect(saved).not.toContain('state=');
      expect(reload).toHaveBeenCalledWith('/auth/callback?next=%2Fdocs%2Fprimary%2Fdoc_01J%3Ftab%3Dlines');
    } finally {
      dispose();
      window.history.replaceState(null, '', '/');
    }
  });

  it('keeps non-auth deep-link query and hash while stripping auth params on normal routes', () => {
    window.history.replaceState(
      null,
      '',
      '/docs/primary/doc_01J00000000000000000000001?tab=lines&code=drop_me&token=drop_too#top',
    );
    const reload = vi.fn();
    const dispose = installBootGuard({ reload, watchdogMs: 0 });
    try {
      window.dispatchEvent(new Event('vite:preloadError', { cancelable: true }));
      document.querySelector('[role="alert"] button')?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      const saved = sessionStorage.getItem('aifina:boot-target') ?? '';
      expect(saved).toBe('/docs/primary/doc_01J00000000000000000000001?tab=lines#top');
      expect(reload).toHaveBeenCalledWith('/docs/primary/doc_01J00000000000000000000001?tab=lines#top');
    } finally {
      dispose();
      window.history.replaceState(null, '', '/');
    }
  });

  it('keeps index.html CSP-safe with noscript fallback and vite base set to /', () => {
    const html = readFileSync(resolve(process.cwd(), 'index.html'), 'utf8');
    expect(html).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
    expect(html).not.toMatch(/<style[\s>]/i);
    expect(html).toContain('<noscript>');

    const viteCfg = readFileSync(resolve(process.cwd(), 'vite.config.ts'), 'utf8');
    expect(viteCfg).toContain("base: '/'");
    expect(viteCfg).toContain("bootGuard: 'src/bootGuard.ts'");
    expect(viteCfg).toContain('separate-boot-guard');
    expect(viteCfg).toContain('AIFINA_API_ORIGIN');
  });
});
