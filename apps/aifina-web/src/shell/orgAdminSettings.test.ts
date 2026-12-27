// @vitest-environment happy-dom
import {createApp, nextTick} from 'vue';
import {afterEach, beforeEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import type {OrgProfileLoader} from './OrgAdminSettingsPanel.vue';
import type {Destination, Navigation, Page, PersonaTransport} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const BASE_SECS = 1_796_000_000;
const EXPIRY_T = BASE_SECS + 60;

const ORG_ADMIN: Destination = {
  role: 'org_admin',
  title: 'Organization Admin',
  screenKey: 'org_admin',
  navSections: ['roles', 'plugins', 'studio', 'org_settings'],
};

function makeAdminPage(opts: {permissionsVersion?: string} = {}): Page {
  return {
    orgId: ORG_A,
    orgTitle: 'Север',
    role: 'org_admin',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-10T10:00:00Z',
    permissionsVersion: opts.permissionsVersion ?? 'p7',
    serverTimeSecs: BASE_SECS,
    validToSecs: EXPIRY_T,
    screen: {
      document: {
        formKey: 'org_admin',
        version: 1,
        schemaSha256: '0'.repeat(64),
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'org_admin',
          title: 'Organization Admin',
          root: {component: 'AfPage', id: 'page_root', children: []},
        },
      },
      bindings: {},
    } as unknown as Page['screen'],
  };
}

async function flush(ticks = 8) {
  for (let i = 0; i < ticks; i++) {
    await nextTick();
    await Promise.resolve();
  }
}

describe('L68b org_admin org_settings compare before save (Z234)', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/?role=org_admin&section=org_settings');
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.innerHTML = '';
  });

  it('keeps edit_profile closed without confirmed backend REST route', async () => {
    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: ORG_ADMIN,
        destinations: [ORG_ADMIN],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeAdminPage()),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {api, orgId: ORG_A, clock: () => BASE_SECS * 1000});
    app.mount(host);
    try {
      await flush();
      expect(host.querySelector('[data-af-org-settings-missing-route]')).toBeTruthy();
      expect(host.querySelector('[data-af-org-settings-prepare]')).toBeNull();
    } finally {
      app.unmount();
      host.remove();
    }
  });

  it('Z234: compares Север -> Маяк at v4, flags stale after remote save Порт v5, cancels and reads Порт v5 with zero saves', async () => {
    let remote = {orgId: ORG_A, name: 'Север', version: 4};
    const loader = vi.fn<OrgProfileLoader>(async () => ({...remote}));
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy);

    const api: PersonaTransport = {
      shell: vi.fn(async (): Promise<Navigation> => ({
        orgId: ORG_A,
        active: ORG_ADMIN,
        destinations: [ORG_ADMIN],
        permissionsVersion: 'p7',
        serverTimeSecs: BASE_SECS,
        validToSecs: EXPIRY_T,
      })),
      screen: vi.fn(async () => makeAdminPage()),
      activate: vi.fn(async () => {}),
      search: vi.fn(async () => []),
      post: vi.fn(async () => ({aggregateId: '', cmdReceiptId: ''})),
    };

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(AfPersonaShell, {
      api,
      orgId: ORG_A,
      clock: () => BASE_SECS * 1000,
      orgProfileLoader: loader,
    });
    app.mount(host);
    try {
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-settings-current]')?.textContent).toContain('Север');
      });
      expect(host.querySelector('[data-af-org-settings-current]')?.textContent).toContain('v4');

      // Prepare rename Север -> Маяк at v4.
      const input = host.querySelector<HTMLInputElement>('[data-af-org-settings-name-input]')!;
      input.value = 'Маяк';
      input.dispatchEvent(new Event('input', {bubbles: true}));
      host.querySelector<HTMLButtonElement>('[data-af-org-settings-prepare]')!.click();
      await flush();

      expect(host.querySelector('[data-af-org-settings-old]')?.textContent).toContain('Север');
      expect(host.querySelector('[data-af-org-settings-old]')?.textContent).toContain('v4');
      expect(host.querySelector('[data-af-org-settings-new]')?.textContent).toContain('Маяк');

      // Remote employee saves Порт v5; refresh flags comparison stale while keeping old/proposed visible.
      remote = {orgId: ORG_A, name: 'Порт', version: 5};
      host.querySelector<HTMLButtonElement>('[data-af-org-settings-refresh]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-settings-stale]')).toBeTruthy();
      });
      expect(host.querySelector('[data-af-org-settings-old]')?.textContent).toContain('Север');
      expect(host.querySelector('[data-af-org-settings-new]')?.textContent).toContain('Маяк');
      expect(host.querySelector('[data-af-org-settings-stale]')?.textContent).toContain('Порт');

      // Cancel and re-read -> shows Порт v5, comparison cleared, zero saves/fetches.
      host.querySelector<HTMLButtonElement>('[data-af-org-settings-cancel]')!.click();
      await vi.waitFor(() => {
        expect(host.querySelector('[data-af-org-settings-compare]')).toBeNull();
      });
      expect(host.querySelector('[data-af-org-settings-current]')?.textContent).toContain('Порт');
      expect(host.querySelector('[data-af-org-settings-current]')?.textContent).toContain('v5');
      expect(fetchSpy).not.toHaveBeenCalled();
    } finally {
      app.unmount();
      host.remove();
    }
  });
});
