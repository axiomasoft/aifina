// @vitest-environment happy-dom
import { createApp, defineComponent, h, nextTick, ref } from 'vue';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  F2_ALLOWED_LOCAL_ACTIONS,
  F2_FORBIDDEN_ACTIONS,
  F2_NAV_CATALOG_VERSION,
  F2_STANDALONE_ENTRY_PATH,
  FederatedOutgoingAccountingSlot,
  buildGridWindowFilter,
  computeVerifiedPeriodTotal,
  isF2AllowedLocalAction,
  mount as slotMount,
  resolvePeriodDateBounds,
  sanitizeF2RelativePath,
  slotId,
  unmount as slotUnmount,
  type F2AllowedNavFilter,
  type F2OutgoingSlotStatusEvent,
} from './FederatedAccountingSlot';
import {
  parsePrefixedUlid,
  type CurrencyCode,
  type F1InvoiceOpenTarget,
  type MinorUnitsStr,
  type SiblingInvoiceScreenV2,
  type UiSchemaV2,
} from '../transport/apiClient';
import type {
  F1HostGateway,
  F1InvoiceGridWindowPage,
  F1InvoiceRow,
} from '../transport/f1HostGateway';

// Explicitly stubbed neighbor contracts for local DOM verification (Z286).
// Real cross-service E2E without stubs runs in C41d / N38.
const DEAL_D = '01940000-0000-7000-8000-000000000012';
const ORG_ID = 'org_01J00000000000000000000001';
const INVOICE_A = 'doc_01J00000000000000000000183';
const INVOICE_B = 'doc_01J00000000000000000000184';
const SNAPSHOT_R12 = 'r12';

function money(minor: string, currency = 'RUB') {
  return { minor: minor as MinorUnitsStr, currency: currency as CurrencyCode };
}

function makeStubScreen(overrides?: Partial<SiblingInvoiceScreenV2>): SiblingInvoiceScreenV2 {
  return {
    schema: 'aifina.ui/v2',
    catalogVersion: 'aifina.ui/v2',
    version: 'v1',
    orgId: ORG_ID,
    role: 'primary_accountant',
    revision: 'rev_1',
    fields: [
      'invoiceId',
      'number',
      'date',
      'status',
      'totalGross',
      'paid',
      'balance',
      'currency',
      'version',
      'revision',
      'snapshot',
      'allowedActions',
    ],
    allowedActions: ['view', 'open', 'pdf'],
    ...overrides,
  };
}

function makeRowA(): F1InvoiceRow {
  return {
    invoiceId: INVOICE_A,
    number: '183',
    date: '2026-12-15',
    status: 'POSTED',
    totalGross: money('1000000'),
    paid: money('700000'),
    balance: money('300000'),
    currency: 'RUB',
    revision: 'rev-1',
    version: 'v1',
  };
}

function makeRowB(): F1InvoiceRow {
  return {
    invoiceId: INVOICE_B,
    number: '184',
    date: '2026-12-16',
    status: 'POSTED',
    totalGross: money('250000'),
    paid: money('0'),
    balance: money('250000'),
    currency: 'RUB',
    revision: 'rev-1',
    version: 'v1',
  };
}

function makeStubWindowPage(
  rows: readonly F1InvoiceRow[] = [makeRowA(), makeRowB()],
  overrides?: Partial<F1InvoiceGridWindowPage>,
): F1InvoiceGridWindowPage {
  return {
    dealUuid: DEAL_D,
    orgId: ORG_ID,
    role: 'primary_accountant',
    snapshot: SNAPSHOT_R12,
    version: 'v1',
    rows,
    nextCursor: null,
    ...overrides,
  };
}

function makeStubGateway(overrides?: Partial<F1HostGateway>): F1HostGateway {
  return {
    getInvoiceScreen: vi.fn().mockResolvedValue(makeStubScreen()),
    listInvoices: vi.fn(),
    getInvoice: vi.fn(),
    gridWindow: vi.fn().mockResolvedValue(makeStubWindowPage()),
    formPreview: vi.fn(),
    ...overrides,
  };
}

function makeSafeSchema(): UiSchemaV2 {
  return {
    schemaVersion: 'aifina.ui/v2',
    schemaId: 'invoice',
    revisionId: parsePrefixedUlid(INVOICE_B),
    title: 'Документы',
    entityRef: 'sibling.invoice',
    brandOklch: ['0.62', '0.14', '245'],
    root: {
      id: 'page_1',
      component: 'AfPage',
      children: [],
    },
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

afterEach(() => {
  document.body.innerHTML = '';
  vi.restoreAllMocks();
});

describe('FederatedOutgoingAccountingSlot (Z286 outgoing read slot parity and revocation)', () => {
  it('matches rows, currency, and 550000 RUB balance between embedded single-root host and standalone Vue on r12', async () => {
    const embeddedGateway = makeStubGateway();
    const standaloneGateway = makeStubGateway();
    const openedTargets: F1InvoiceOpenTarget[] = [];
    const embeddedStatuses: F2OutgoingSlotStatusEvent[] = [];
    const restoredFilters: F2AllowedNavFilter[] = [];

    // Stubbed FlexCRM host shell owning the single shell header and single Vue root.
    const StubHostShell = defineComponent({
      name: 'StubHostShell',
      setup() {
        return () =>
          h('div', { 'data-stub-host-shell': 'true' }, [
            h('header', { 'data-stub-host-header': 'true' }, 'Бухгалтерия'),
            h(FederatedOutgoingAccountingSlot, {
              gateway: embeddedGateway,
              dealUuid: DEAL_D,
              role: 'primary_accountant',
              routeKey: 'primary_docs',
              catalogVersion: F2_NAV_CATALOG_VERSION,
              permissionsVersion: 'p7',
              mappingVersion: 'm3',
              expectedSnapshot: SNAPSHOT_R12,
              expectedOrgId: ORG_ID,
              filter: { period: '2026-12', direction: 'outgoing' },
              mode: 'embedded',
              backPath: `/sales/deals/${DEAL_D}`,
              onOpenDocument: (target) => openedTargets.push(target),
              onStatusChange: (ev) => embeddedStatuses.push(ev),
              onRestoreFilter: (f) => restoredFilters.push(f),
            }),
          ]);
      },
    });

    const embeddedEl = document.createElement('div');
    const standaloneEl = document.createElement('div');
    document.body.append(embeddedEl, standaloneEl);

    const embeddedApp = createApp(StubHostShell);
    const standaloneApp = createApp(FederatedOutgoingAccountingSlot, {
      gateway: standaloneGateway,
      dealUuid: DEAL_D,
      role: 'primary_accountant',
      routeKey: 'primary_docs',
      catalogVersion: F2_NAV_CATALOG_VERSION,
      permissionsVersion: 'p7',
      mappingVersion: 'm3',
      expectedSnapshot: SNAPSHOT_R12,
      expectedOrgId: ORG_ID,
      filter: { period: '2026-12', direction: 'outgoing' },
      mode: 'standalone',
    });

    embeddedApp.mount(embeddedEl);
    standaloneApp.mount(standaloneEl);

    try {
      await vi.waitFor(() => {
        expect(embeddedEl.querySelector('[data-f2-state="ready"]')).not.toBeNull();
        expect(standaloneEl.querySelector('[data-f2-state="ready"]')).not.toBeNull();
      });

      // Exactly 1 shell header in embedded mode (owned by host) and 1 in standalone mode.
      expect(embeddedEl.querySelectorAll('header')).toHaveLength(1);
      expect(
        embeddedEl.querySelector('[data-f2-accounting-slot]')?.querySelectorAll('header'),
      ).toHaveLength(0);
      expect(standaloneEl.querySelectorAll('header')).toHaveLength(1);

      expect(
        embeddedEl.querySelector('[data-f2-accounting-slot]')?.getAttribute('data-f2-history-owner'),
      ).toBe('flexcrm_host');
      expect(
        standaloneEl
          .querySelector('[data-f2-accounting-slot]')
          ?.getAttribute('data-f2-history-owner'),
      ).toBe('aifina_standalone');

      // Backend allowlist check: period maps to dateFrom/dateTo and direction is NOT forwarded.
      expect(embeddedGateway.gridWindow).toHaveBeenCalledWith(
        {
          dealUuid: DEAL_D,
          version: 'v1',
          limit: 50,
          snapshot: SNAPSHOT_R12,
          filter: { dateFrom: '2026-12-01', dateTo: '2026-12-31' },
        },
        expect.any(AbortSignal),
      );

      // Identical rows, currencies, and total balance across embedded and standalone shells.
      const embeddedRows = [...embeddedEl.querySelectorAll('[data-invoice-id]')].map((el) => ({
        id: el.getAttribute('data-invoice-id'),
        text: el.textContent,
      }));
      const standaloneRows = [...standaloneEl.querySelectorAll('[data-invoice-id]')].map((el) => ({
        id: el.getAttribute('data-invoice-id'),
        text: el.textContent,
      }));
      expect(embeddedRows).toEqual(standaloneRows);
      expect(embeddedRows.map((r) => r.id)).toEqual([INVOICE_A, INVOICE_B]);

      const embeddedSlot = embeddedEl.querySelector('[data-f2-accounting-slot]')!;
      const standaloneSlot = standaloneEl.querySelector('[data-f2-accounting-slot]')!;
      expect(embeddedSlot.getAttribute('data-f2-total-balance-minor')).toBe('550000');
      expect(embeddedSlot.getAttribute('data-f2-total-balance-currency')).toBe('RUB');
      expect(standaloneSlot.getAttribute('data-f2-total-balance-minor')).toBe('550000');
      expect(standaloneSlot.getAttribute('data-f2-total-balance-currency')).toBe('RUB');
      expect(embeddedSlot.getAttribute('data-f2-total-hidden')).toBe('false');
      expect(embeddedSlot.getAttribute('data-f2-effects-count')).toBe('0');
      expect(embeddedEl.querySelector('[data-f2-total="visible"]')?.textContent?.replace(/\u00a0/g, ' ')).toContain('5 500,00');

      // Row action opens only allowed read target with zero writes.
      embeddedEl.querySelector<HTMLButtonElement>(`[data-f2-open="${INVOICE_B}"]`)!.click();
      expect(openedTargets).toEqual([
        {
          kind: 'invoice',
          dealUuid: DEAL_D,
          invoiceId: INVOICE_B,
          orgId: ORG_ID,
          role: 'primary_accountant',
          snapshot: SNAPSHOT_R12,
          revision: 'rev-1',
          version: 'v1',
        },
      ]);
      expect(restoredFilters).toEqual([{ period: '2026-12', direction: 'outgoing' }]);
      expect(embeddedStatuses.at(-1)?.effectsCount).toBe(0);
    } finally {
      embeddedApp.unmount();
      standaloneApp.unmount();
    }
  });

  it('never substitutes hidden, incomplete, mixed-currency, or empty totals with zero', async () => {
    const cases: Array<{ name: string; screen: SiblingInvoiceScreenV2; page: F1InvoiceGridWindowPage; expectedState: string }> = [
      {
        name: 'balance field omitted from screen schema',
        screen: makeStubScreen({ fields: ['invoiceId', 'number', 'date', 'status'] }),
        page: makeStubWindowPage(),
        expectedState: 'ready',
      },
      {
        name: 'paginated partial window (nextCursor != null)',
        screen: makeStubScreen(),
        page: makeStubWindowPage([makeRowA()], { nextCursor: 'opaque_next' }),
        expectedState: 'ready',
      },
      {
        name: 'mixed currencies (RUB + USD)',
        screen: makeStubScreen(),
        page: makeStubWindowPage([
          makeRowA(),
          {
            ...makeRowB(),
            currency: 'USD',
            totalGross: money('250000', 'USD'),
            paid: money('0', 'USD'),
            balance: money('250000', 'USD'),
          },
        ]),
        expectedState: 'ready',
      },
      {
        name: 'confirmed empty period',
        screen: makeStubScreen(),
        page: makeStubWindowPage([]),
        expectedState: 'empty_confirmed',
      },
    ];

    for (const testCase of cases) {
      const gateway = makeStubGateway({
        getInvoiceScreen: vi.fn().mockResolvedValue(testCase.screen),
        gridWindow: vi.fn().mockResolvedValue(testCase.page),
      });
      const host = document.createElement('div');
      document.body.append(host);
      const app = createApp(FederatedOutgoingAccountingSlot, {
        gateway,
        dealUuid: DEAL_D,
        permissionsVersion: 'p7',
        filter: { period: '2026-12', direction: 'outgoing' },
      });
      app.mount(host);
      try {
        await vi.waitFor(() =>
          expect(host.querySelector(`[data-f2-state="${testCase.expectedState}"]`)).not.toBeNull(),
        );
        const slot = host.querySelector('[data-f2-accounting-slot]')!;
        expect(slot.getAttribute('data-f2-total-hidden'), testCase.name).toBe('true');
        expect(slot.getAttribute('data-f2-total-balance-minor'), testCase.name).toBe('');
        expect(host.querySelector('[data-f2-total-label="hidden"]')?.textContent, testCase.name).toBe('Итог скрыт');
        expect(host.querySelector('[data-f2-total="visible"]'), testCase.name).toBeNull();
      } finally {
        app.unmount();
        host.remove();
      }
    }

    expect(computeVerifiedPeriodTotal([makeRowA(), makeRowB()], { balanceVisible: false, hasMorePages: false })).toBeNull();
    expect(computeVerifiedPeriodTotal([makeRowA(), makeRowB()], { balanceVisible: true, hasMorePages: true })).toBeNull();
    expect(computeVerifiedPeriodTotal([], { balanceVisible: true, hasMorePages: false })).toBeNull();
    expect(computeVerifiedPeriodTotal([makeRowA(), makeRowB()], { balanceVisible: true, hasMorePages: false })).toEqual(money('550000'));
  });

  it('aborts and hides stale response on mid-flight role switch/direction revocation, then restores filter without ticket', async () => {
    const firstWindow = deferred<F1InvoiceGridWindowPage>();
    const gateway = makeStubGateway({
      gridWindow: vi
        .fn()
        .mockImplementationOnce(() => firstWindow.promise)
        .mockResolvedValue(makeStubWindowPage()),
    });

    const role = ref('primary_accountant');
    const permissionsVersion = ref('p7');
    const revoked = ref(false);
    const direction = ref<string>('outgoing');
    const hostAbort = ref(new AbortController());
    const statuses: F2OutgoingSlotStatusEvent[] = [];
    const restoredFilters: F2AllowedNavFilter[] = [];

    const host = document.createElement('div');
    document.body.append(host);
    const app = createApp(() =>
      h(FederatedOutgoingAccountingSlot, {
        gateway,
        dealUuid: DEAL_D,
        role: role.value,
        routeKey: 'primary_docs',
        permissionsVersion: permissionsVersion.value,
        revoked: revoked.value,
        signal: hostAbort.value.signal,
        filter: { period: '2026-12', direction: direction.value },
        backPath: `/sales/deals/${DEAL_D}?token=secret-strip-me&returnTo=https://evil.example`,
        standaloneHref: `${F2_STANDALONE_ENTRY_PATH}?ticket=drop-me`,
        onStatusChange: (ev) => statuses.push(ev),
        onRestoreFilter: (f) => restoredFilters.push(f),
      }),
    );
    app.mount(host);

    try {
      await vi.waitFor(() => expect(gateway.gridWindow).toHaveBeenCalledTimes(1));
      const inFlightSignal = (gateway.gridWindow as ReturnType<typeof vi.fn>).mock.calls[0]?.[1] as AbortSignal;
      expect(inFlightSignal.aborted).toBe(false);

      // Simulate neighbor-tab role switch + revocation BEFORE rows arrive.
      hostAbort.value.abort();
      revoked.value = true;
      permissionsVersion.value = 'p8';
      await nextTick();
      expect(inFlightSignal.aborted).toBe(true);

      // Resolve stale p7 response with 550000 RUB — must stay completely hidden.
      firstWindow.resolve(makeStubWindowPage());
      await new Promise((r) => setTimeout(r, 10));

      const slot = host.querySelector('[data-f2-accounting-slot]')!;
      expect(slot.getAttribute('data-f2-state')).toBe('denied');
      expect(slot.getAttribute('data-f2-permissions-version')).toBe('p8');
      expect(slot.getAttribute('data-f2-stale-hidden')).toBe('true');
      expect(slot.getAttribute('data-f2-total-hidden')).toBe('true');
      expect(slot.getAttribute('data-f2-effects-count')).toBe('0');
      expect(slot.getAttribute('data-f2-back-path')).toBe(`/sales/deals/${DEAL_D}`);
      expect(host.querySelector('[data-f2-rows]')).toBeNull();
      expect(host.querySelector('[data-f2-standalone-entry]')?.getAttribute('href')).toBe(
        F2_STANDALONE_ENTRY_PATH,
      );

      // Restore admission (p9) without any ticket -> allowed filter 2026-12 / outgoing recovers cleanly.
      hostAbort.value = new AbortController();
      role.value = 'primary_accountant';
      direction.value = 'outgoing';
      revoked.value = false;
      permissionsVersion.value = 'p9';
      await vi.waitFor(() =>
        expect(host.querySelector('[data-f2-state="ready"]')).not.toBeNull(),
      );

      expect(slot.getAttribute('data-f2-permissions-version')).toBe('p9');
      expect(slot.getAttribute('data-f2-total-balance-minor')).toBe('550000');
      expect(slot.getAttribute('data-f2-effects-count')).toBe('0');
      expect(restoredFilters.at(-1)).toEqual({ period: '2026-12', direction: 'outgoing' });
      expect(statuses.every((s) => s.effectsCount === 0)).toBe(true);

      // Signal-only abort + fresh signal replacement recovers cleanly without changing permissionsVersion.
      hostAbort.value.abort();
      await nextTick();
      expect(slot.getAttribute('data-f2-state')).toBe('cancelled');
      expect(slot.getAttribute('data-f2-stale-hidden')).toBe('true');
      expect(slot.getAttribute('data-f2-total-hidden')).toBe('true');
      hostAbort.value = new AbortController();
      await vi.waitFor(() =>
        expect(host.querySelector('[data-f2-state="ready"]')).not.toBeNull(),
      );
      expect(slot.getAttribute('data-f2-total-balance-minor')).toBe('550000');
      expect(slot.getAttribute('data-f2-effects-count')).toBe('0');
    } finally {
      app.unmount();
    }
  });

  it('fails closed on disallowed pair, direction, version, mapping, and backend 403/404/409/503 without fabricating totals', async () => {
    const cases: Array<{ name: string; props: Record<string, unknown>; expectedState: string; expectedCode: string }> = [
      {
        name: 'disallowed role chief_accountant',
        props: { role: 'chief_accountant', routeKey: 'primary_docs' },
        expectedState: 'denied',
        expectedCode: 'f2.nav.pair_not_enabled',
      },
      {
        name: 'disallowed direction incoming',
        props: { filter: { period: '2026-12', direction: 'incoming' } },
        expectedState: 'denied',
        expectedCode: 'f2.nav.direction_forbidden',
      },
      {
        name: 'unsupported catalog version',
        props: { catalogVersion: '2.0' },
        expectedState: 'denied',
        expectedCode: 'f2.nav.unsupported_version',
      },
      {
        name: 'mapping version mismatch',
        props: { mappingVersion: 'm2' },
        expectedState: 'denied',
        expectedCode: 'f2.nav.mapping_mismatch',
      },
      {
        name: 'backend 403 denied',
        props: {
          gateway: makeStubGateway({
            gridWindow: vi.fn().mockRejectedValue({ status: 403, code: 'aifina.authz.denied' }),
          }),
        },
        expectedState: 'denied',
        expectedCode: 'aifina.authz.denied',
      },
      {
        name: 'backend 404 not found (no substitution)',
        props: {
          gateway: makeStubGateway({
            gridWindow: vi.fn().mockRejectedValue({ status: 404, code: 'aifina.not_found' }),
          }),
        },
        expectedState: 'denied',
        expectedCode: 'aifina.not_found',
      },
      {
        name: 'backend 409 snapshot conflict',
        props: {
          gateway: makeStubGateway({
            gridWindow: vi.fn().mockRejectedValue({ status: 409, code: 'aifina.conflict.snapshot_stale' }),
          }),
        },
        expectedState: 'denied',
        expectedCode: 'aifina.conflict.snapshot_stale',
      },
      {
        name: 'backend 503 unavailable shows retry',
        props: {
          gateway: makeStubGateway({
            gridWindow: vi.fn().mockRejectedValue({ status: 503, code: 'aifina.unavailable' }),
          }),
        },
        expectedState: 'error',
        expectedCode: 'aifina.unavailable',
      },
    ];

    for (const tc of cases) {
      const host = document.createElement('div');
      document.body.append(host);
      const app = createApp(FederatedOutgoingAccountingSlot, {
        gateway: makeStubGateway(),
        dealUuid: DEAL_D,
        permissionsVersion: 'p7',
        filter: { period: '2026-12', direction: 'outgoing' },
        ...tc.props,
      });
      app.mount(host);
      try {
        await vi.waitFor(() =>
          expect(host.querySelector(`[data-f2-state="${tc.expectedState}"]`)).not.toBeNull(),
        );
        const slot = host.querySelector('[data-f2-accounting-slot]')!;
        expect(slot.getAttribute('data-f2-error-code'), tc.name).toBe(tc.expectedCode);
        expect(slot.getAttribute('data-f2-total-hidden'), tc.name).toBe('true');
        expect(slot.getAttribute('data-f2-effects-count'), tc.name).toBe('0');
        expect(host.querySelector('[data-f2-back-btn="true"]'), tc.name).not.toBeNull();
        expect(host.querySelector('[data-f2-standalone-entry="true"]'), tc.name).not.toBeNull();
        if (tc.expectedState === 'error') {
          expect(host.querySelector('[data-f2-retry-btn="true"]'), tc.name).not.toBeNull();
        }
      } finally {
        app.unmount();
        host.remove();
      }
    }
  });

  it('enforces calendar period bounds, action allowlist, URL sanitization, and single-root mount()', async () => {
    expect(slotId).toBe('aifina.nav.accounting');
    expect(resolvePeriodDateBounds('2026-12')).toEqual({
      dateFrom: '2026-12-01',
      dateTo: '2026-12-31',
    });
    expect(resolvePeriodDateBounds('2024-02')).toEqual({
      dateFrom: '2024-02-01',
      dateTo: '2024-02-29',
    });
    expect(resolvePeriodDateBounds('2026-02')).toEqual({
      dateFrom: '2026-02-01',
      dateTo: '2026-02-28',
    });
    expect(() => resolvePeriodDateBounds('2026-13')).toThrow('f2.nav.invalid_period');
    expect(buildGridWindowFilter({ period: '2026-12', direction: 'outgoing', currency: 'RUB' })).toEqual({
      dateFrom: '2026-12-01',
      dateTo: '2026-12-31',
      currency: 'RUB',
    });

    for (const action of F2_ALLOWED_LOCAL_ACTIONS) {
      expect(isF2AllowedLocalAction(action)).toBe(true);
    }
    for (const forbidden of F2_FORBIDDEN_ACTIONS) {
      expect(isF2AllowedLocalAction(forbidden)).toBe(false);
    }
    expect(isF2AllowedLocalAction('unknown_action')).toBe(false);

    expect(
      sanitizeF2RelativePath(
        `/sales/deals/${DEAL_D}?workspace=w1&token=x&session_id=y&jti=z&confirmInvoice=1`,
        '/sales/deals',
      ),
    ).toBe(`/sales/deals/${DEAL_D}?workspace=w1`);
    expect(sanitizeF2RelativePath('https://evil.example/app', '/sales/deals')).toBe('/sales/deals');
    expect(sanitizeF2RelativePath('//evil.example/app', '/sales/deals')).toBe('/sales/deals');

    // Legacy mount() with profile: 'f2' + hostGateway mounts single root and honors filter & signal.
    const container = document.createElement('section');
    document.body.append(container);
    const gateway = makeStubGateway();
    const abortCtrl = new AbortController();
    const dispose1 = slotMount(container, {
      route: '/app/accounting/invoices',
      schema: makeSafeSchema(),
      hostGateway: gateway,
      dealUuid: DEAL_D,
      profile: 'f2',
      permissionsVersion: 'p7',
      filter: { period: '2026-12', direction: 'outgoing' },
      signal: abortCtrl.signal,
    });
    try {
      await vi.waitFor(() =>
        expect(container.querySelector('[data-f2-state="ready"]')).not.toBeNull(),
      );
      expect(container.querySelectorAll('[data-f2-accounting-slot]')).toHaveLength(1);
      expect(
        container.querySelector('[data-f2-accounting-slot]')?.getAttribute('data-f2-total-balance-minor'),
      ).toBe('550000');

      abortCtrl.abort();
      await nextTick();
      expect(container.querySelector('[data-f2-state="cancelled"]')).not.toBeNull();
      expect(container.querySelector('[data-f2-rows]')).toBeNull();
    } finally {
      dispose1();
      slotUnmount(container);
    }
  });
});
