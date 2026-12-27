// @vitest-environment happy-dom
import { createApp, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { F1AccountingReadView } from './F1AccountingReadView';
import {
  F1_HOST_ADAPTER_VERSION,
  F1_MANIFEST_SCHEMA_VERSION,
  F1_SUPPORTED_VERSIONS,
  type F1DensityMode,
  type F1HostComponentEventsV1,
  type F1HostNavigatorPort,
  type F1HostVersionTuple,
  type F1ReadResponseV1,
  type F1ThemeMode,
} from './f1HostComponentContract';
import type {
  F1DealInvoicesPage,
  F1HostGateway,
  F1InvoiceFormPreview,
  F1InvoiceRow,
} from '../transport/f1HostGateway';
import type {
  CurrencyCode,
  F1InvoiceOpenTarget,
  MinorUnitsStr,
  SiblingInvoiceScreenV2,
} from '../transport/apiClient';
import { loadF1AccountingReadView } from './f1HostExport';

const DEAL_UUID = '01950000-0000-7000-8000-000000000001';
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

function makeRow(invoiceId = 'doc_01J00000000000000000000184'): F1InvoiceRow {
  return {
    invoiceId,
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

function makePage(rows: readonly F1InvoiceRow[] = [makeRow()]): F1DealInvoicesPage {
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

function makePreview(invoiceId = 'doc_01J00000000000000000000184'): F1InvoiceFormPreview {
  return {
    dealUuid: DEAL_UUID,
    orgId: ORG_ID,
    role: ROLE,
    snapshot: 'r12',
    invoiceId,
    revision: 'rev_1',
    version: 'v1',
    number: '184',
  };
}

function makeTarget(invoiceId = 'doc_01J00000000000000000000184'): F1InvoiceOpenTarget {
  return {
    kind: 'invoice',
    dealUuid: DEAL_UUID,
    invoiceId,
    orgId: ORG_ID,
    role: ROLE,
    snapshot: 'r12',
    revision: 'rev_1',
    version: 'v1',
  };
}

function makeGateway(overrides?: Partial<F1HostGateway>): F1HostGateway {
  return {
    getInvoiceScreen: vi.fn().mockResolvedValue(makeScreen()),
    listInvoices: vi.fn().mockResolvedValue(makePage()),
    getInvoice: vi.fn(),
    gridWindow: vi.fn(),
    formPreview: vi.fn().mockResolvedValue(makePreview()),
    ...overrides,
  };
}

function makeNavigator(): F1HostNavigatorPort {
  return {
    navigate: vi.fn(),
    requestReturn: vi.fn(),
    focusReturn: vi.fn(),
  };
}

afterEach(() => {
  document.body.innerHTML = '';
  document.documentElement.removeAttribute('data-theme');
  document.documentElement.removeAttribute('lang');
  vi.restoreAllMocks();
});

describe('F1AccountingReadView lazy export (C26b, Z271, Z272)', () => {
  it('loads lazily and renders read-only rows without accounting commands or global mutations', async () => {
    const Loaded = await loadF1AccountingReadView();
    expect(Loaded).toBe(F1AccountingReadView);

    const gateway = makeGateway();
    const navigator = makeNavigator();
    const completed: F1ReadResponseV1[] = [];
    const titles: string[] = [];
    const navigated: F1InvoiceOpenTarget[] = [];
    const events: F1HostComponentEventsV1 = {
      onTitleChange: (t) => titles.push(t),
      onCompleted: (e) => completed.push(e),
      onNavigateRequest: (t) => navigated.push(t),
    };

    const container = document.createElement('div');
    document.body.append(container);
    const controller = new AbortController();

    const app = createApp(() =>
      h(Loaded, {
        versions: F1_SUPPORTED_VERSIONS,
        placementId: 'aifina_deal_postings_tab',
        nodeId: 'host_node_deal_tab_1',
        generation: 1,
        target: makeTarget(),
        theme: 'light',
        locale: 'ru',
        density: 'comfortable',
        navigator,
        transport: gateway,
        signal: controller.signal,
        checkUnsavedChanges: () => false,
        events,
      }),
    );
    app.mount(container);

    try {
      await vi.waitFor(() => expect(container.querySelector('[data-status="ready"]')).not.toBeNull());
      expect(titles[0]).toBe('Счета сделки');
      expect(completed.at(-1)?.outcome).toBe('ok');
      expect(gateway.getInvoiceScreen).toHaveBeenCalledTimes(1);
      expect(gateway.listInvoices).toHaveBeenCalledTimes(1);
      expect(gateway.formPreview).toHaveBeenCalledTimes(1);
      expect(container.textContent).not.toContain('Выставить счёт');
      expect(container.textContent).not.toContain('Создать поступление');
      expect(document.documentElement.getAttribute('data-theme')).toBeNull();

      const openBtn = container.querySelector<HTMLButtonElement>('[data-af-f1-open="doc_01J00000000000000000000184"]');
      expect(openBtn).not.toBeNull();
      openBtn!.click();
      expect(navigated).toHaveLength(1);
      expect(navigator.navigate).toHaveBeenCalledTimes(1);
      expect(navigated[0]?.kind).toBe('invoice');
    } finally {
      app.unmount();
    }
  });

  it('switches theme, density, locale reactively, returns focus on Escape, and leaves zero listeners on unmount/remount (Z272)', async () => {
    const gateway = makeGateway();
    const navigator = makeNavigator();
    const theme = ref<F1ThemeMode>('light');
    const density = ref<F1DensityMode>('comfortable');
    const locale = ref('ru');
    const generation = ref(1);
    const controller = new AbortController();
    const addSpy = vi.spyOn(controller.signal, 'addEventListener');
    const removeSpy = vi.spyOn(controller.signal, 'removeEventListener');

    const mountOnce = async () => {
      const container = document.createElement('div');
      document.body.append(container);
      const app = createApp(() =>
        h(F1AccountingReadView, {
          placementId: 'aifina_deal_postings_tab',
          nodeId: 'host_node_deal_tab_1',
          generation: generation.value,
          target: makeTarget(),
          theme: theme.value,
          locale: locale.value,
          density: density.value,
          navigator,
          transport: gateway,
          signal: controller.signal,
          checkUnsavedChanges: () => false,
        }),
      );
      app.mount(container);
      await vi.waitFor(() => expect(container.querySelector('[data-status="ready"]')).not.toBeNull());
      return { app, container };
    };

    const first = await mountOnce();
    const root1 = first.container.querySelector<HTMLElement>('[data-af-f1-host-view="true"]')!;
    expect(root1.getAttribute('data-theme')).toBe('light');
    expect(root1.getAttribute('data-density')).toBe('comfortable');
    expect(root1.getAttribute('lang')).toBe('ru');

    theme.value = 'dark';
    density.value = 'compact';
    locale.value = 'en';
    await nextTick();
    expect(root1.getAttribute('data-theme')).toBe('dark');
    expect(root1.getAttribute('data-density')).toBe('compact');
    expect(root1.getAttribute('lang')).toBe('en');
    expect(root1.querySelector('h2')?.textContent).toBe('Deal invoices');

    root1.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await vi.waitFor(() => expect(navigator.focusReturn).toHaveBeenCalledTimes(1));
    expect(navigator.requestReturn).toHaveBeenCalledTimes(1);

    first.app.unmount();
    first.container.remove();
    expect(removeSpy).toHaveBeenCalledTimes(addSpy.mock.calls.length);

    generation.value = 2;
    const second = await mountOnce();
    const root2 = second.container.querySelector<HTMLElement>('[data-af-f1-host-view="true"]')!;
    expect(root2.getAttribute('data-generation')).toBe('2');

    // Triggering host abort after second mount fires exactly one reaction on active instance.
    controller.abort();
    await nextTick();
    expect(root2.getAttribute('data-status')).toBe('idle');

    second.app.unmount();
    second.container.remove();
    expect(removeSpy).toHaveBeenCalledTimes(addSpy.mock.calls.length);
  });

  it('aborts in-flight read and discards late response when C21 generation bumps', async () => {
    let resolveFirst: ((page: F1DealInvoicesPage) => void) | undefined;
    const gateway = makeGateway({
      listInvoices: vi
        .fn()
        .mockImplementationOnce(
          () =>
            new Promise<F1DealInvoicesPage>((resolve) => {
              resolveFirst = resolve;
            }),
        )
        .mockResolvedValueOnce(makePage([makeRow('doc_01J00000000000000000000999')])),
      formPreview: vi.fn().mockResolvedValue(makePreview('doc_01J00000000000000000000999')),
    });
    const generation = ref(1);
    const controller = new AbortController();
    const container = document.createElement('div');
    document.body.append(container);

    const app = createApp(() =>
      h(F1AccountingReadView, {
        placementId: 'aifina_deal_postings_tab',
        nodeId: 'host_node_deal_tab_1',
        generation: generation.value,
        target: makeTarget('doc_01J00000000000000000000999'),
        navigator: makeNavigator(),
        transport: gateway,
        signal: controller.signal,
        checkUnsavedChanges: () => false,
      }),
    );
    app.mount(container);

    try {
      await vi.waitFor(() => expect(gateway.listInvoices).toHaveBeenCalledTimes(1));
      generation.value = 2;
      await vi.waitFor(() =>
        expect(container.querySelector('[data-invoice-id="doc_01J00000000000000000000999"]')).not.toBeNull(),
      );

      // Late reply from generation 1 must be ignored.
      resolveFirst?.(makePage([makeRow('doc_01J_STALE_GEN_1')]));
      await nextTick();
      expect(container.querySelector('[data-invoice-id="doc_01J_STALE_GEN_1"]')).toBeNull();
      expect(container.querySelector('[data-invoice-id="doc_01J00000000000000000000999"]')).not.toBeNull();
    } finally {
      app.unmount();
    }
  });

  it('shows single explanation with standalone fallback without ticket on version mismatch and makes zero gateway calls (Z271)', async () => {
    const gateway = makeGateway();
    const completed: F1ReadResponseV1[] = [];
    const incompatible: F1HostVersionTuple = {
      ...F1_SUPPORTED_VERSIONS,
      adapterVersion: 'v2',
    };
    const container = document.createElement('div');
    document.body.append(container);
    const app = createApp(() =>
      h(F1AccountingReadView, {
        versions: incompatible,
        placementId: 'aifina_deal_postings_tab',
        nodeId: 'host_node_deal_tab_1',
        generation: 1,
        target: makeTarget(),
        navigator: makeNavigator(),
        transport: gateway,
        signal: new AbortController().signal,
        checkUnsavedChanges: () => false,
        standaloneHref: '/app/accounting/invoices',
        events: { onCompleted: (e) => completed.push(e) },
      }),
    );
    app.mount(container);

    try {
      await vi.waitFor(() =>
        expect(container.querySelector('[data-af-f1-error="unsupported_version"]')).not.toBeNull(),
      );
      const link = container.querySelector<HTMLAnchorElement>('[data-af-f1-standalone-fallback="true"]');
      expect(link?.getAttribute('href')).toBe('/app/accounting/invoices');
      expect(link?.getAttribute('href')).not.toContain('ticket');
      expect(completed.at(-1)?.outcome).toBe('unsupported_version');
      expect(completed.at(-1)?.fallback).toBe('standalone_entry_without_ticket');
      expect(gateway.getInvoiceScreen).not.toHaveBeenCalled();
      expect(gateway.listInvoices).not.toHaveBeenCalled();
      expect(F1_HOST_ADAPTER_VERSION).toBe('v1');
      expect(F1_MANIFEST_SCHEMA_VERSION).toBe('2.0');
    } finally {
      app.unmount();
    }
  });

  it('handles 403 denied, network error with retry, and closed placement cleanly', async () => {
    const gateway = makeGateway({
      getInvoiceScreen: vi
        .fn()
        .mockRejectedValueOnce({ status: 403, code: 'aifina.authz.denied' })
        .mockRejectedValueOnce(new Error('offline'))
        .mockResolvedValueOnce(makeScreen()),
    });
    const completed: F1ReadResponseV1[] = [];
    const placementId = ref<'aifina_deal_postings_tab' | 'aifina_company_reconciliation_tab'>(
      'aifina_deal_postings_tab',
    );
    const generation = ref(1);
    const container = document.createElement('div');
    document.body.append(container);

    const app = createApp(() =>
      h(F1AccountingReadView, {
        placementId: placementId.value,
        nodeId: 'host_node_deal_tab_1',
        generation: generation.value,
        target: makeTarget(),
        navigator: makeNavigator(),
        transport: gateway,
        signal: new AbortController().signal,
        checkUnsavedChanges: () => false,
        events: { onCompleted: (e) => completed.push(e) },
      }),
    );
    app.mount(container);

    try {
      await vi.waitFor(() =>
        expect(container.querySelector('[data-af-f1-error="contact_admin"]')).not.toBeNull(),
      );
      expect(completed.at(-1)?.outcome).toBe('denied');
      expect(completed.at(-1)?.fallback).toBe('contact_admin');

      generation.value = 2;
      await vi.waitFor(() =>
        expect(container.querySelector('[data-af-f1-error="network_error"]')).not.toBeNull(),
      );
      expect(completed.at(-1)?.outcome).toBe('network_error');
      expect(completed.at(-1)?.retryable).toBe(true);

      container.querySelector<HTMLButtonElement>('[data-af-f1-retry="true"]')!.click();
      await vi.waitFor(() => expect(container.querySelector('[data-status="ready"]')).not.toBeNull());

      placementId.value = 'aifina_company_reconciliation_tab';
      generation.value = 3;
      await vi.waitFor(() =>
        expect(container.querySelector('[data-af-f1-error="unavailable"]')).not.toBeNull(),
      );
    } finally {
      app.unmount();
    }
  });
});
