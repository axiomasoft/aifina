// @vitest-environment happy-dom
import { readFileSync, existsSync } from 'node:fs';
import { resolve } from 'node:path';
import { createApp, h, nextTick } from 'vue';
import { createMemoryHistory, createRouter, RouterView } from 'vue-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { mount as legacyMount, slotId, unmount as legacyUnmount } from './FederatedAccountingSlot';
import { F1AccountingReadView, F1_STANDALONE_ENTRY_PATH } from './F1AccountingReadView';
import { F1_SUPPORTED_VERSIONS, type F1HostNavigatorPort, type F1ReadResponseV1 } from './f1HostComponentContract';
import { App } from '../App';
import type {
  CurrencyCode,
  F1InvoiceOpenTarget,
  MinorUnitsStr,
  PrefixedUlid,
  SiblingInvoiceScreenV2,
  UiSchemaV2,
} from '../transport/apiClient';
import type {
  F1DealInvoicesPage,
  F1HostGateway,
  F1InvoiceFormPreview,
  F1InvoiceRow,
} from '../transport/f1HostGateway';
import type { PersonaTransport } from '../shell/personaTransport';

const DEAL_UUID = '01950000-0000-7000-8000-000000000001';
const INVOICE_B = 'doc_01J00000000000000000000184';
const ORG_ID = 'org_01J00000000000000000000001';
const ROLE = 'chief_accountant';

function money(minor: string, currency = 'RUB') {
  return { minor: minor as MinorUnitsStr, currency: currency as CurrencyCode };
}

function makeScreen(): SiblingInvoiceScreenV2 {
  return {
    schema: 'aifina.ui/v2',
    catalogVersion: 'aifina.ui/v2',
    version: 'v1',
    orgId: ORG_ID,
    role: ROLE,
    revision: 'rev_1',
    fields: ['invoiceId', 'number', 'date', 'status', 'totalGross', 'paid', 'balance'],
    allowedActions: ['view', 'open', 'pdf'],
  };
}

function makeInvoiceB(): F1InvoiceRow {
  return {
    invoiceId: INVOICE_B,
    number: '184',
    date: '2026-12-16',
    status: 'POSTED',
    totalGross: money('250000'),
    paid: money('0'),
    balance: money('250000'),
    currency: 'RUB',
    revision: 'rev_1',
    version: 'v1',
  };
}

function makeTargetB(): F1InvoiceOpenTarget {
  return {
    kind: 'invoice',
    dealUuid: DEAL_UUID,
    invoiceId: INVOICE_B,
    orgId: ORG_ID,
    role: ROLE,
    snapshot: 'r12',
    revision: 'rev_1',
    version: 'v1',
  };
}

function makePage(rows: readonly F1InvoiceRow[] = [makeInvoiceB()]): F1DealInvoicesPage {
  return {
    dealUuid: DEAL_UUID,
    orgId: ORG_ID,
    role: ROLE,
    snapshot: 'r12',
    version: 'v1',
    invoices: rows,
    nextCursor: null,
  };
}

function makePreview(): F1InvoiceFormPreview {
  return {
    dealUuid: DEAL_UUID,
    orgId: ORG_ID,
    role: ROLE,
    snapshot: 'r12',
    invoiceId: INVOICE_B,
    revision: 'rev_1',
    version: 'v1',
    number: '184',
  };
}

function makeStandaloneGateway(overrides?: Partial<F1HostGateway>): F1HostGateway {
  return {
    getInvoiceScreen: vi.fn().mockResolvedValue(makeScreen()),
    listInvoices: vi.fn().mockResolvedValue(makePage()),
    getInvoice: vi.fn(),
    gridWindow: vi.fn(),
    formPreview: vi.fn().mockResolvedValue(makePreview()),
    ...overrides,
  };
}

function makeSafeSchema(schemaId = 'sibling.invoice.read'): UiSchemaV2 {
  return {
    schemaVersion: 'aifina.ui/v2',
    revisionId: 'rev_01J00000000000000000000001' as PrefixedUlid,
    schemaId,
    title: 'Счета',
    entityRef: 'invoice',
    brandOklch: ['0.6', '0.1', '240'],
    root: {
      id: 'page_1',
      component: 'AfPage',
      label: 'Счета',
      children: [],
    },
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  vi.restoreAllMocks();
});

describe('C26c standalone entry and legacy mount parity (Z272)', () => {
  it('renders invoice b on r12 inside standalone router shell, supports close/refresh/history back and blocks close when dirty', async () => {
    const gateway = makeStandaloneGateway();
    let dirty = false;
    const eventsLog: F1ReadResponseV1[] = [];
    const controller = new AbortController();

    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        {
          path: '/home',
          component: { template: '<div data-standalone-home="true">Home</div>' },
        },
        {
          path: F1_STANDALONE_ENTRY_PATH,
          component: () => {
            const navigator: F1HostNavigatorPort = {
              navigate: (target) => {
                void router.push(`${F1_STANDALONE_ENTRY_PATH}/${target.invoiceId}`);
              },
              requestReturn: () => {
                void router.push('/home');
              },
              focusReturn: () => {
                document.getElementById('return-anchor')?.focus();
              },
            };
            return h(F1AccountingReadView, {
              versions: F1_SUPPORTED_VERSIONS,
              placementId: 'aifina_deal_postings_tab',
              nodeId: 'standalone_invoice_view',
              generation: 1,
              target: makeTargetB(),
              theme: 'light',
              locale: 'ru',
              density: 'comfortable',
              navigator,
              transport: gateway,
              signal: controller.signal,
              checkUnsavedChanges: () => dirty,
              events: { onCompleted: (e) => eventsLog.push(e) },
            });
          },
        },
        {
          path: `${F1_STANDALONE_ENTRY_PATH}/:invoiceId`,
          component: { template: '<div data-standalone-detail="true">Detail</div>' },
        },
      ],
    });

    const anchor = document.createElement('button');
    anchor.id = 'return-anchor';
    document.body.append(anchor);
    const host = document.createElement('div');
    document.body.append(host);

    await router.push('/home');
    await router.push(F1_STANDALONE_ENTRY_PATH);
    const app = createApp(RouterView).use(router);
    app.mount(host);

    try {
      await vi.waitFor(() => expect(host.querySelector('[data-status="ready"]')).not.toBeNull());
      const rowText = host.querySelector(`[data-invoice-id="${INVOICE_B}"]`)?.textContent ?? '';
      // Matches C19 r12 invoice b (number 184, date 2026-12-16, 2 500,00 RUB balance).
      expect(rowText).toContain('184');
      expect(rowText).toContain('2026-12-16');
      expect(rowText.replace(/\u00a0/g, ' ')).toContain('2 500,00');
      expect(rowText).toContain('RUB');
      expect(eventsLog.at(-1)?.outcome).toBe('ok');

      // Unsaved draft blocks close and preserves current route.
      dirty = true;
      host.querySelector<HTMLButtonElement>('[data-af-f1-close="true"]')!.click();
      await nextTick();
      expect(router.currentRoute.value.path).toBe(F1_STANDALONE_ENTRY_PATH);

      // Clearing dirty allows close and returns focus to anchor.
      dirty = false;
      host.querySelector<HTMLButtonElement>('[data-af-f1-close="true"]')!.click();
      await vi.waitFor(() => expect(router.currentRoute.value.path).toBe('/home'));
      expect(document.activeElement).toBe(anchor);

      // Browser history back returns to invoices page and refreshes cleanly.
      router.back();
      await vi.waitFor(() => expect(host.querySelector('[data-status="ready"]')).not.toBeNull());
      expect(gateway.listInvoices).toHaveBeenCalledTimes(2);
      expect(host.querySelector(`[data-invoice-id="${INVOICE_B}"]`)).not.toBeNull();

      // Open invoice pushes standalone detail route and back returns to list.
      host.querySelector<HTMLButtonElement>(`[data-af-f1-open="${INVOICE_B}"]`)!.click();
      await vi.waitFor(() =>
        expect(router.currentRoute.value.path).toBe(`${F1_STANDALONE_ENTRY_PATH}/${INVOICE_B}`),
      );
      router.back();
      await vi.waitFor(() => expect(host.querySelector('[data-status="ready"]')).not.toBeNull());
      expect(host.querySelectorAll('[data-af-f1-header="true"]')).toHaveLength(1);
    } finally {
      app.unmount();
      controller.abort();
    }
  });

  it('handles 403/503/404 negative transitions without substituting missing objects in standalone mode', async () => {
    const gateway = makeStandaloneGateway({
      getInvoiceScreen: vi
        .fn()
        .mockRejectedValueOnce({ status: 403, code: 'aifina.authz.denied' })
        .mockRejectedValueOnce({ status: 503, code: 'aifina.unavailable' })
        .mockRejectedValueOnce({ status: 404, code: 'aifina.not_found' }),
    });
    const host = document.createElement('div');
    document.body.append(host);
    const controller = new AbortController();
    const mountWithGen = (gen: number) =>
      createApp(() =>
        h(F1AccountingReadView, {
          placementId: 'aifina_deal_postings_tab',
          nodeId: 'standalone_neg',
          generation: gen,
          target: makeTargetB(),
          navigator: { navigate: vi.fn(), requestReturn: vi.fn(), focusReturn: vi.fn() },
          transport: gateway,
          signal: controller.signal,
          checkUnsavedChanges: () => false,
        }),
      );

    let app = mountWithGen(1);
    app.mount(host);
    await vi.waitFor(() => expect(host.querySelector('[data-af-f1-error="contact_admin"]')).not.toBeNull());
    expect(host.querySelector(`[data-invoice-id="${INVOICE_B}"]`)).toBeNull();
    app.unmount();

    app = mountWithGen(2);
    app.mount(host);
    await vi.waitFor(() => expect(host.querySelector('[data-af-f1-error="network_error"]')).not.toBeNull());
    expect(host.querySelector('[data-af-f1-retry="true"]')).not.toBeNull();
    app.unmount();

    app = mountWithGen(3);
    app.mount(host);
    await vi.waitFor(() => expect(host.querySelector('[data-af-f1-error="not_found"]')).not.toBeNull());
    expect(host.querySelector('[data-af-f1-rows="true"]')).toBeNull();
    app.unmount();
  });

  it('mounts standalone App without CRM host adapter enabled by default', async () => {
    const personaApi: PersonaTransport = {
      screen: vi.fn().mockResolvedValue({ schema: makeSafeSchema('standalone.home') }),
      overview: vi.fn().mockResolvedValue({}),
      queue: vi.fn().mockResolvedValue({ rows: [] }),
      explain: vi.fn().mockResolvedValue({}),
      command: vi.fn(),
    } as unknown as PersonaTransport;
    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(App, {
      personaApi,
      orgId: ORG_ID,
      orgTitle: 'ООО Альфа',
    });
    app.mount(host);
    try {
      await nextTick();
      expect(host.querySelector('main')?.getAttribute('data-af-org-id')).toBe(ORG_ID);
      expect(host.querySelector('[data-af-f1-host-view="true"]')).toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('preserves legacy FederatedAccountingSlot.mount export for existing consumers', () => {
    expect(slotId).toBe('aifina.nav.accounting');
    const container = document.createElement('div');
    document.body.append(container);

    expect(() =>
      legacyMount(container, {
        route: 'https://evil.example/app/accounting/invoices',
        schema: makeSafeSchema(),
        getSiblingToken: async () => 'stub',
      }),
    ).toThrow(/Invalid accounting route/);

    expect(() =>
      legacyMount(container, {
        route: '/app/accounting/invoices',
        schema: makeSafeSchema(),
      }),
    ).toThrow(/Sibling token provider or hostGateway required/);

    const dispose1 = legacyMount(container, {
      route: '/app/accounting/invoices',
      schema: makeSafeSchema(),
      getSiblingToken: async () => 'stub',
    });
    expect(container.childNodes.length).toBeGreaterThan(0);

    // Remount replaces previous root cleanly without leaving duplicate roots.
    const dispose2 = legacyMount(container, {
      route: '/app/accounting/invoices',
      schema: makeSafeSchema(),
      hostGateway: makeStandaloneGateway(),
      dealUuid: DEAL_UUID,
    });
    // Disposing stale mount must not tear down the new active root.
    dispose1();
    expect(container.childNodes.length).toBeGreaterThan(0);
    dispose2();
    legacyUnmount(container);

    expect(() =>
      legacyMount(container, {
        route: '/app/accounting/invoices',
        schema: makeSafeSchema('ledger.manual_memo'),
        hostGateway: makeStandaloneGateway(),
        dealUuid: DEAL_UUID,
      }),
    ).toThrow(/FORBIDDEN_F1_MANUAL_MEMO/);
  });

  it('contains zero Flex/CRM host modules in the standalone bundle inventory', () => {
    const appRoot = resolve(process.cwd());
    const bundlePath = resolve(appRoot, 'node_modules/.bundle.json');
    if (!existsSync(bundlePath)) return;
    const inv = JSON.parse(readFileSync(bundlePath, 'utf8')) as Record<string, string[]>;
    for (const [chunk, mods] of Object.entries(inv)) {
      const relative = mods.map((m) => m.replace(`${appRoot}/`, ''));
      const hits = relative.filter((m) =>
        /flexcrm|F1AccountingReadView|f1HostExport|f1HostComponentContract|f1HostGateway/i.test(m),
      );
      expect(hits, `unexpected Flex dependency in ${chunk}`).toEqual([]);
    }
  });
});
