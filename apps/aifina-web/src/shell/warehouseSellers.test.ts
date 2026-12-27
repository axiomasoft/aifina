// @vitest-environment happy-dom
import {createApp, h, nextTick} from 'vue';
import {afterEach, describe, expect, it, vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {ContributionRegistry} from '../extensions/ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {
  WAREHOUSE_SELLERS_ACTION_ID,
  WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE,
  WAREHOUSE_SELLERS_INCOMPLETE_NOTE,
  WAREHOUSE_SELLERS_SCREEN_ID,
  WAREHOUSE_SELLERS_SOURCE_UNCONFIGURED_MESSAGE,
  buildSellerReportListPath,
  buildSellerReportViewPath,
  computeSellerReconciliation,
  parseSellerReportListResponse,
  parseSellerReportViewResponse,
  type SellerReportListItem,
  type SellerReportListRequest,
  type SellerReportListResponse,
  type SellerReportReadRequest,
  type SellerReportSummary,
} from './warehouseSellers';
import {
  PersonaProblem,
  personaTransport,
  type Destination,
  type Navigation,
  type Page,
  type PersonaTransport,
} from './personaTransport';

const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const CAB_M = 'cab_m';
const CAB_N = 'cab_n';
const REP_Z219 = 'rep_z219';

const WMS_DEST: Destination = {
  role: 'warehouse_marketplace',
  title: 'Склад и площадки',
  screenKey: 'warehouse_marketplace',
  navSections: ['stock', 'movements', 'stocktakes', 'sellers'],
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return {promise, resolve, reject};
}

async function flush(ticks = 6) {
  for (let i = 0; i < ticks; i++) {
    await Promise.resolve();
    await nextTick();
  }
}

function makeWmsPage(orgId = ORG_A, permissionsVersion = 'p7'): Page {
  return {
    orgId,
    orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
    role: 'warehouse_marketplace',
    permissionsVersion,
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-25T10:00:00Z',
    screen: {
      bindings: {},
      document: {
        schemaJson: {
          schemaVersion: 'aifina.ui/v2',
          schemaId: 'warehouse_marketplace',
          entityRef: 'warehouse_marketplace',
          revisionId: parsePrefixedUlid('cst_00000000000000000000000001'),
          title: 'Склад и площадки',
          brandOklch: ['0', '0', '0'],
          root: {
            id: 'page_root',
            component: 'AfPage',
            children: [
              {id: 'stock', component: 'AfSection', label: 'Остатки'},
              {id: 'movements', component: 'AfSection', label: 'Движения'},
              {id: 'stocktakes', component: 'AfSection', label: 'Инвентаризация'},
              {id: 'sellers', component: 'AfSection', label: 'Площадки'},
            ],
          },
        },
      },
    },
  };
}

function makeBackendWireZ219(overrides: Record<string, unknown> = {}) {
  return {
    data: {
      aggregateId: 'srep_01J00000000000000000000001',
      postingStatus: 'POSTED',
      controlForPay: {minor: '65000', currency: 'RUB'},
      calculatedLinesNet: {minor: '65000', currency: 'RUB'},
      reconciliationDelta: {minor: '0', currency: 'RUB'},
      diagnostic: null,
      documentId: 'doc_z219',
      journalEntryId: 'jrn_z219',
      period: {start: '2026-12-01', end: '2026-12-31'},
      pageAcknowledged: true,
      nextCursor: null,
      complete: true,
      lines: [
        {id: 'lin_1', fingerprint: 'fp_1', operation: 'SALE', qtyMicro: '-1000000', netForPay: {minor: '100000', currency: 'RUB'}, documentRef: 'sale-1'},
        {id: 'lin_2', fingerprint: 'fp_2', operation: 'RETURN', qtyMicro: '1000000', netForPay: {minor: '-20000', currency: 'RUB'}, originLineId: 'lin_1', documentRef: 'ret-1'},
        {id: 'lin_3', fingerprint: 'fp_3', operation: 'COMMISSION', qtyMicro: '0', netForPay: {minor: '-10000', currency: 'RUB'}},
        {id: 'lin_4', fingerprint: 'fp_4', operation: 'LOGISTICS', qtyMicro: '0', netForPay: {minor: '-5000', currency: 'RUB'}},
        {id: 'lin_tr', fingerprint: 'fp_tr', operation: 'FBO_TRANSFER', qtyMicro: '-2000000', netForPay: {minor: '99999', currency: 'RUB'}},
      ],
      payout: {
        expected: {minor: '65000', currency: 'RUB'},
        settled: {minor: '60000', currency: 'RUB'},
        residual: {minor: '5000', currency: 'RUB'},
        status: 'PARTIAL_PAYOUT_IN_TRANSIT',
        evidence: [{bankStatementRowId: 'bsr_1', journalEntryId: 'jrn_pay_1'}],
      },
      ...overrides,
    },
    meta: {requestId: 'req_z219', policyEpoch: 7, idempotencyReplayed: false},
  };
}

function makeListItem(overrides: Partial<SellerReportListItem> = {}): SellerReportListItem {
  return {
    aggregateId: 'srep_01J00000000000000000000001',
    orgId: ORG_A,
    cabinetId: CAB_M,
    cabinetLabel: 'Кабинет М',
    externalReportId: REP_Z219,
    postingStatus: 'POSTED',
    payoutStatus: 'PARTIAL_PAYOUT_IN_TRANSIT',
    periodStart: '2026-12-01',
    periodEnd: '2026-12-31',
    ...overrides,
  };
}

function mountShell(api: PersonaTransport, orgId = ORG_A) {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const app = createApp({
    render: () =>
      h(AfPersonaShell, {
        api,
        registry: new ContributionRegistry(),
        orgId,
        orgTitle: orgId === ORG_A ? 'ООО «Альфа»' : 'ООО «Бета»',
      }),
  });
  app.mount(host);
  return {
    host,
    unmount: () => {
      app.unmount();
      host.remove();
    },
  };
}

function baseApi(overrides: Partial<PersonaTransport> = {}): PersonaTransport {
  const nav: Navigation = {
    active: WMS_DEST,
    destinations: [WMS_DEST],
    orgId: ORG_A,
    orgTitle: 'ООО «Альфа»',
    permissionsVersion: 'p7',
    period: '2026-12-01 — 2026-12-31',
    freshness: '2026-12-25T10:00:00Z',
  };
  return {
    shell: vi.fn(async () => nav),
    activate: vi.fn(async () => {}),
    screen: vi.fn(async () => makeWmsPage()),
    search: vi.fn(async () => []),
    post: vi.fn(async () => {
      throw new Error('unexpected write');
    }),
    ...overrides,
  };
}

afterEach(() => {
  window.history.replaceState({}, '', '/');
  document.body.innerHTML = '';
});

describe('L53b · warehouse_marketplace sellers & compare_sales (Z219)', () => {
  it('builds exact live metadata view path and parses backend sellers.report.get contract without floats', () => {
    const path = buildSellerReportViewPath(CAB_M, REP_Z219);
    expect(path).toBe(
      `/api/v1/metadata/views/sellers.report.get?filters=${encodeURIComponent(JSON.stringify({cabinetId: CAB_M, externalReportId: REP_Z219}))}`,
    );

    const parsed = parseSellerReportViewResponse(makeBackendWireZ219(), {
      orgId: ORG_A,
      cabinetId: CAB_M,
      externalReportId: REP_Z219,
      canRead: true,
      canIngestStage: false,
      canPost: false,
      permissionsVersion: 'p7',
    });
    expect(parsed).not.toBeNull();
    const recon = computeSellerReconciliation(parsed!);
    expect(recon).toEqual({
      currency: 'RUB',
      salesMinor: '100000',
      returnsMinor: '-20000',
      commissionMinor: '-10000',
      servicesMinor: '-5000',
      otherNetMinor: '0',
      calculatedNetMinor: '65000',
      payoutSettledMinor: '60000',
      payoutResidualMinor: '5000',
      reportStatus: 'POSTED',
      payoutStatus: 'PARTIAL_PAYOUT_IN_TRANSIT',
      transferLinesExcluded: 1,
      complete: true,
    });
  });

  it('shows honest unconfigured state when no seller report list source is bound', async () => {
    window.history.replaceState({}, '', '/?role=warehouse_marketplace&section=sellers');
    const {host, unmount} = mountShell(baseApi());
    await flush();

    expect(host.querySelector(`[data-af-screen-id="${WAREHOUSE_SELLERS_SCREEN_ID}"]`)).not.toBeNull();
    expect(host.querySelector('[data-af-sellers-unconfigured]')?.textContent).toContain(
      WAREHOUSE_SELLERS_SOURCE_UNCONFIGURED_MESSAGE,
    );
    unmount();
  });

  it('handles interrupted last page, loads final line, opens payout 60000 / residual 5000, separates statuses, and returns focus', async () => {
    window.history.replaceState({}, '', `/?role=warehouse_marketplace&section=sellers&cab=${CAB_M}`);
    const listSellerReports = vi.fn(async (): Promise<SellerReportListResponse> => ({
      orgId: ORG_A,
      permissionsVersion: 'p7',
      canRead: true,
      canIngestStage: false,
      canPost: false,
      allowedCabinets: [{id: CAB_M, label: 'Кабинет М'}],
      complete: true,
      items: [makeListItem()],
    }));
    const readSellerReport = vi.fn(async (req: SellerReportReadRequest): Promise<SellerReportSummary> => {
      if (!req.cursor) {
        return parseSellerReportViewResponse(
          makeBackendWireZ219({
            complete: false,
            pageAcknowledged: false,
            nextCursor: 'cur_last_line',
            lines: [
              {id: 'lin_1', fingerprint: 'fp_1', operation: 'SALE', qtyMicro: '-1000000', netForPay: {minor: '100000', currency: 'RUB'}},
              {id: 'lin_2', fingerprint: 'fp_2', operation: 'RETURN', qtyMicro: '1000000', netForPay: {minor: '-20000', currency: 'RUB'}},
              {id: 'lin_3', fingerprint: 'fp_3', operation: 'COMMISSION', qtyMicro: '0', netForPay: {minor: '-10000', currency: 'RUB'}},
            ],
          }),
          {orgId: ORG_A, cabinetId: CAB_M, externalReportId: REP_Z219, canRead: true, canIngestStage: false, canPost: false, permissionsVersion: 'p7'},
        )!;
      }
      return parseSellerReportViewResponse(
        makeBackendWireZ219({
          complete: true,
          pageAcknowledged: true,
          nextCursor: null,
          lines: [
            {id: 'lin_4', fingerprint: 'fp_4', operation: 'LOGISTICS', qtyMicro: '0', netForPay: {minor: '-5000', currency: 'RUB'}},
            {id: 'lin_tr', fingerprint: 'fp_tr', operation: 'FBO_TRANSFER', qtyMicro: '-2000000', netForPay: {minor: '99999', currency: 'RUB'}},
          ],
        }),
        {orgId: ORG_A, cabinetId: CAB_M, externalReportId: REP_Z219, canRead: true, canIngestStage: false, canPost: false, permissionsVersion: 'p7'},
      )!;
    });

    const {host, unmount} = mountShell(baseApi({listSellerReports, readSellerReport}));
    await flush();

    const compareBtn = host.querySelector<HTMLButtonElement>(`[data-af-sellers-compare="${REP_Z219}"]`);
    expect(compareBtn?.getAttribute('data-af-action-id')).toBe(WAREHOUSE_SELLERS_ACTION_ID);
    compareBtn?.click();
    await flush();

    // Incomplete report must warn and NOT confirm final net.
    expect(host.querySelector('[data-af-sellers-incomplete]')?.textContent).toContain(
      WAREHOUSE_SELLERS_INCOMPLETE_NOTE,
    );
    expect(host.querySelector('[data-af-seller-report-net]')?.textContent).toContain('Неполный отчёт');

    // Recover last line.
    host.querySelector<HTMLButtonElement>('[data-af-sellers-load-more-lines]')?.click();
    await flush();

    expect(host.querySelector('[data-af-sellers-incomplete]')).toBeNull();
    expect(host.querySelector('[data-af-seller-report-net]')?.textContent).toContain('65000 коп. RUB');
    expect(host.querySelector('[data-af-seller-payout-settled]')?.textContent).toContain('60000 коп. RUB');
    expect(host.querySelector('[data-af-seller-payout-residual]')?.textContent).toContain('5000 коп. RUB');
    expect(host.querySelector('[data-af-seller-report-status]')?.textContent).toBe('POSTED');
    expect(host.querySelector('[data-af-seller-payout-status]')?.textContent).toBe('PARTIAL_PAYOUT_IN_TRANSIT');
    expect(host.querySelector('[data-af-seller-transfer-notice]')?.textContent).toContain('не признана продажей');

    // Switch to payout tab.
    host.querySelector<HTMLButtonElement>('[data-af-sellers-tab-payout]')?.click();
    await flush();
    const payoutView = host.querySelector('[data-af-seller-payout-view]');
    expect(payoutView?.textContent).toContain('Подтверждено: 60000 коп. RUB');
    expect(payoutView?.textContent).toContain('Остаток: 5000 коп. RUB');
    expect(window.location.search).toContain('sview=payout');

    // Close and verify focus returns to initiator button.
    host.querySelector<HTMLButtonElement>('[data-af-sellers-close]')?.click();
    await flush();
    expect(document.activeElement?.getAttribute('data-af-sellers-compare')).toBe(REP_Z219);
    unmount();
  });

  it('shows empty CTA "Выбрать площадку и загрузить отчёт" on full empty response', async () => {
    window.history.replaceState({}, '', '/?role=warehouse_marketplace&section=sellers');
    const listSellerReports = vi.fn(async (): Promise<SellerReportListResponse> => ({
      orgId: ORG_A,
      permissionsVersion: 'p7',
      canRead: true,
      canIngestStage: false,
      canPost: false,
      allowedCabinets: [{id: CAB_M, label: 'Кабинет М'}],
      complete: true,
      items: [],
    }));
    const {host, unmount} = mountShell(baseApi({listSellerReports}));
    await flush();

    const cta = host.querySelector<HTMLButtonElement>('[data-af-sellers-empty-cta]');
    expect(cta?.textContent).toContain('Выбрать площадку и загрузить отчёт');
    cta?.click();
    await flush();
    expect(listSellerReports).toHaveBeenCalledTimes(2);
    unmount();
  });

  it('clears basis fields on 403 denied basis and keeps only safe support ref', async () => {
    window.history.replaceState({}, '', `/?role=warehouse_marketplace&section=sellers&cab=${CAB_M}`);
    const {host, unmount} = mountShell(baseApi({
      listSellerReports: vi.fn(async () => ({
        orgId: ORG_A,
        permissionsVersion: 'p7',
        canRead: true,
        canIngestStage: false,
        canPost: false,
        allowedCabinets: [{id: CAB_M, label: 'Кабинет М'}],
        complete: true,
        items: [makeListItem()],
      })),
      readSellerReport: vi.fn(async () => {
        throw await PersonaProblem.from(
          new Response(
            JSON.stringify({
              type: 'about:blank',
              title: 'Forbidden',
              status: 403,
              detail: 'Private payout leaked text',
              code: 'aifina.auth.permission_denied',
              category: 'auth',
              retryable: false,
            }),
            {
              status: 403,
              headers: {
                'content-type': 'application/problem+json',
                'x-request-id': 'req_seller_403',
              },
            },
          ),
        );
      }),
    }));
    await flush();

    host.querySelector<HTMLButtonElement>(`[data-af-sellers-compare="${REP_Z219}"]`)?.click();
    await flush();

    const alert = host.querySelector('[data-af-sellers-detail-forbidden]');
    expect(alert?.textContent).toContain(WAREHOUSE_SELLERS_BASIS_DENIED_MESSAGE);
    expect(alert?.textContent).toContain('req_seller_403');
    expect(alert?.textContent).not.toContain('Private payout leaked text');
    expect(host.querySelector('[data-af-seller-lines]')).toBeNull();
    unmount();
  });

  it('fences delayed stale response from cabinet M when navigating back to cabinet N', async () => {
    const delayedM = deferred<SellerReportSummary>();
    const listSellerReports = vi.fn(async (req: SellerReportListRequest): Promise<SellerReportListResponse> => ({
      orgId: ORG_A,
      permissionsVersion: 'p7',
      canRead: true,
      canIngestStage: false,
      canPost: false,
      allowedCabinets: [{id: CAB_M, label: 'Кабинет М'}, {id: CAB_N, label: 'Кабинет Н'}],
      complete: true,
      items: req.cabinetId === CAB_N
        ? [makeListItem({aggregateId: 'srep_n', cabinetId: CAB_N, cabinetLabel: 'Кабинет Н', externalReportId: 'rep_n'})]
        : [makeListItem()],
    }));
    const readSellerReport = vi.fn(async (req: SellerReportReadRequest) => {
      if (req.cabinetId === CAB_M) return delayedM.promise;
      return parseSellerReportViewResponse(
        makeBackendWireZ219({aggregateId: 'srep_n', controlForPay: {minor: '12000', currency: 'RUB'}}),
        {orgId: ORG_A, cabinetId: CAB_N, externalReportId: 'rep_n', canRead: true, canIngestStage: false, canPost: false, permissionsVersion: 'p7'},
      )!;
    });

    window.history.replaceState({}, '', `/?role=warehouse_marketplace&section=sellers&cab=${CAB_M}`);
    const {host, unmount} = mountShell(baseApi({listSellerReports, readSellerReport}));
    await flush();

    host.querySelector<HTMLButtonElement>(`[data-af-sellers-compare="${REP_Z219}"]`)?.click();
    await flush();

    window.history.pushState({}, '', `/?role=warehouse_marketplace&section=sellers&cab=${CAB_N}`);
    window.dispatchEvent(new PopStateEvent('popstate'));
    await flush();

    expect(host.querySelector('[data-af-seller-report-row="rep_n"]')).not.toBeNull();
    expect(host.querySelector('[data-af-sellers-detail]')).toBeNull();

    // Resolve stale detail response from cabinet M.
    delayedM.resolve(
      parseSellerReportViewResponse(makeBackendWireZ219(), {
        orgId: ORG_A,
        cabinetId: CAB_M,
        externalReportId: REP_Z219,
        canRead: true,
        canIngestStage: false,
        canPost: false,
        permissionsVersion: 'p7',
      })!,
    );
    await flush();

    expect(host.querySelector('[data-af-seller-report-row="rep_n"]')).not.toBeNull();
    expect(host.querySelector('[data-af-sellers-detail]')).toBeNull();
    expect(window.location.search).toContain(`cab=${CAB_N}`);
    unmount();
  });

  it('locks workspace on p7 -> p8 revocation and rejects foreign orgId response', async () => {
    window.history.replaceState({}, '', '/?role=warehouse_marketplace&section=sellers');
    const {host, unmount} = mountShell(baseApi({
      listSellerReports: vi.fn(async () => ({
        orgId: ORG_A,
        permissionsVersion: 'p8',
        canRead: true,
        canIngestStage: false,
        canPost: false,
        allowedCabinets: [{id: CAB_M, label: 'Кабинет М'}],
        complete: true,
        items: [makeListItem()],
      })),
    }));
    await flush();
    expect(host.querySelector('[data-af-seller-report-row]')).toBeNull();
    expect(host.textContent).toContain('Права доступа изменились');
    unmount();

    const {host: host2, unmount: unmount2} = mountShell(baseApi({
      listSellerReports: vi.fn(async () => ({
        orgId: ORG_B,
        permissionsVersion: 'p7',
        canRead: true,
        canIngestStage: false,
        canPost: false,
        allowedCabinets: [{id: CAB_M, label: 'Кабинет М'}],
        complete: true,
        items: [makeListItem({orgId: ORG_B})],
      })),
    }));
    await flush();
    expect(host2.querySelector('[data-af-seller-report-row]')).toBeNull();
    unmount2();
  });

  it('wires live HTTP sellers.report.list and sellers.report.get with org guard', async () => {
    expect(buildSellerReportListPath({cabinetId: CAB_M, limit: 20}))
      .toBe(`/api/v1/metadata/views/sellers.report.list?filters=${encodeURIComponent(JSON.stringify({cabinetId: CAB_M, limit: 20}))}`);

    const liveList = {
      data: {
        orgId: ORG_A,
        permissionsVersion: 'p7',
        canRead: true,
        canIngestStage: true,
        canPost: false,
        allowedCabinets: [{id: CAB_M, label: 'WB (cab-m)'}],
        complete: true,
        nextCursor: null,
        items: [{
          aggregateId: 'rpt_01J00000000000000000000001',
          orgId: ORG_A,
          cabinetId: CAB_M,
          cabinetLabel: 'WB (cab-m)',
          externalReportId: REP_Z219,
          postingStatus: 'POSTED',
          payoutStatus: 'PARTIAL_PAYOUT_IN_TRANSIT',
          periodStart: '2026-12-01',
          periodEnd: '2026-12-31',
        }],
      },
      meta: {requestId: 'req_list', policyEpoch: 7, idempotencyReplayed: false},
    };
    const parsedList = parseSellerReportListResponse(liveList);
    expect(parsedList?.canRead).toBe(true);
    expect(parsedList?.canIngestStage).toBe(true);
    expect(parsedList?.canPost).toBe(false);
    expect(parsedList?.items[0]?.externalReportId).toBe(REP_Z219);

    const liveDetail = makeBackendWireZ219({
      orgId: ORG_A,
      permissionsVersion: 'p7',
      canRead: true,
      canIngestStage: true,
      canPost: false,
    });
    const fetchSpy = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes('/metadata/views/sellers.report.list')) {
        return new Response(JSON.stringify(liveList), {status: 200, headers: {'Content-Type': 'application/json'}});
      }
      if (url.includes('/metadata/views/sellers.report.get')) {
        return new Response(JSON.stringify(liveDetail), {status: 200, headers: {'Content-Type': 'application/json'}});
      }
      return new Response(JSON.stringify({}), {status: 404, headers: {'Content-Type': 'application/json'}});
    });
    vi.stubGlobal('fetch', fetchSpy);
    try {
      const list = await personaTransport.listSellerReports!({orgId: ORG_A, cabinetId: CAB_M, limit: 20});
      expect(list.items).toHaveLength(1);
      expect(list.canPost).toBe(false);
      const rep = await personaTransport.readSellerReport!({orgId: ORG_A, cabinetId: CAB_M, externalReportId: REP_Z219});
      expect(rep.canIngestStage).toBe(true);
      expect(rep.canPost).toBe(false);
      expect(computeSellerReconciliation(rep)?.payoutResidualMinor).toBe('5000');
      expect(fetchSpy).toHaveBeenCalledTimes(2);
      await expect(
        personaTransport.listSellerReports!({orgId: ORG_B, cabinetId: CAB_M, limit: 20}),
      ).rejects.toMatchObject({status: 403});
      await expect(
        personaTransport.readSellerReport!({orgId: ORG_B, cabinetId: CAB_M, externalReportId: REP_Z219}),
      ).rejects.toMatchObject({status: 403});
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
