// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act } from '../frameTest';
import {
  AifinaApiClient,
  parsePrefixedUlid,
  type SiblingInvoiceScreenV2,
  type UiSchemaV2,
} from '../transport/apiClient';
import {
  createHostF1Gateway,
  reconcileF1ReadContext,
  siblingF1InvoiceTransport,
  validateF1FormPreview,
  validateF1GridWindowPage,
  type F1HostGateway,
} from '../grid/gridTransport';
import { DealInvoices } from './dealInvoices';
import { mount } from '../federation/FederatedAccountingSlot';

const DEAL_D = '01963a80-7c10-7000-8000-0000000000d1';
const DEAL_OTHER = '01963a80-7c10-7000-8000-0000000000d2';
const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const INV_A = 'doc_01J00000000000000000000183';
const INV_B = 'doc_01J00000000000000000000184';
const SNAP_1 = 'v1:7:0123456789abcdef01234567';
const SNAP_2 = 'v1:8:fedcba9876543210fedcba98';

function screenOk(overrides: Partial<SiblingInvoiceScreenV2> = {}): SiblingInvoiceScreenV2 {
  return {
    schema: 'aifina.ui/v2',
    catalogVersion: 'aifina.ui/v2',
    version: 'v1',
    orgId: ORG_A,
    role: 'manager',
    revision: 'rev_0123456789abcdef',
    fields: [
      'invoiceId',
      'number',
      'date',
      'status',
      'totalGross',
      'paid',
      'balance',
      'currency',
      'revision',
      'version',
      'allowedActions',
    ],
    allowedActions: ['view', 'open', 'pdf'],
    ...overrides,
  };
}

function rowB(overrides: Record<string, unknown> = {}) {
  return {
    invoiceId: INV_B,
    number: '184',
    date: '2026-12-16',
    status: 'POSTED',
    totalGross: { minor: '250000', currency: 'RUB' },
    paid: { minor: '0', currency: 'RUB' },
    balance: { minor: '250000', currency: 'RUB' },
    currency: 'RUB',
    revision: '2',
    version: 'v1',
    ...overrides,
  };
}

function gridWindowEnvelope(
  rows: unknown[],
  overrides: Record<string, unknown> = {},
  nextCursor: string | null = null,
) {
  return {
    data: {
      dealUuid: DEAL_D,
      orgId: ORG_A,
      role: 'manager',
      snapshot: SNAP_1,
      version: 'v1',
      rows,
      ...overrides,
    },
    meta: { nextCursor, requestId: 'req_1', policyEpoch: 7, idempotencyReplayed: false },
  };
}

function previewEnvelope(overrides: Record<string, unknown> = {}) {
  return {
    data: {
      dealUuid: DEAL_D,
      orgId: ORG_A,
      role: 'manager',
      snapshot: SNAP_1,
      invoiceId: INV_B,
      number: '184',
      date: '2026-12-16',
      status: 'POSTED',
      totalGross: { minor: '250000', currency: 'RUB' },
      paid: { minor: '0', currency: 'RUB' },
      balance: { minor: '250000', currency: 'RUB' },
      currency: 'RUB',
      revision: '2',
      version: 'v1',
      allowedActions: ['view', 'open', 'pdf'],
      ...overrides,
    },
    meta: { nextCursor: null, requestId: 'req_2', policyEpoch: 7, idempotencyReplayed: false },
  };
}

describe('C19a host-session F1 gateway (Z260, Z264)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('Z260: sends only closed host operations with same-origin cookies and CSRF, zero sibling tokens', async () => {
    const fetchMock = vi.fn<typeof fetch>();
    vi.stubGlobal('fetch', fetchMock);
    const gateway = createHostF1Gateway({
      csrfToken: () => 'csrf-host-token',
    });

    fetchMock
      .mockResolvedValueOnce(Response.json(screenOk()))
      .mockResolvedValueOnce(Response.json(gridWindowEnvelope([rowB()])))
      .mockResolvedValueOnce(Response.json(previewEnvelope()));

    const controller = new AbortController();
    const screen = await gateway.getInvoiceScreen({ version: 'aifina.ui/v2' }, controller.signal);
    const win = await gateway.gridWindow(
      { dealUuid: DEAL_D, version: 'v1', limit: 50, sort: { field: 'date', dir: 'asc' } },
      controller.signal,
    );
    const preview = await gateway.formPreview(
      { dealUuid: DEAL_D, invoiceId: INV_B, version: 'v1', snapshot: win.snapshot, revision: '2' },
      controller.signal,
    );

    reconcileF1ReadContext({ screen, window: win, preview });

    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(fetchMock.mock.calls[0]?.[0]).toBe(
      '/api/v1/seams/sibling/screens/invoice?version=aifina.ui%2Fv2',
    );
    expect(fetchMock.mock.calls[1]?.[0]).toBe('/api/v1/seams/sibling/invoice/grid-window');
    expect(fetchMock.mock.calls[2]?.[0]).toBe('/api/v1/seams/sibling/invoice/form-preview');

    for (const call of fetchMock.mock.calls) {
      const init = call[1]!;
      const headers = new Headers(init.headers);
      expect(init.credentials).toBe('same-origin');
      expect(headers.get('X-Sibling-Token')).toBeNull();
      expect(headers.get('Authorization')).toBeNull();
      expect(headers.get('AiFina-Version')).toBe('2026-10-01');
      if (init.method === 'POST') {
        expect(headers.get('X-CSRF-Token')).toBe('csrf-host-token');
        expect(headers.get('Content-Type')).toBe('application/json');
      }
    }

    // Verify canonical JCS sorted keys in POST body.
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe(
      `{"dealUuid":"${DEAL_D}","limit":50,"sort":{"dir":"asc","field":"date"}}`,
    );
  });

  it('Z260: rejects foreign base paths, invalid ids/limits/filters, non-JSON responses, and missing CSRF/Origin 403', async () => {
    const fetchMock = vi.fn<typeof fetch>();
    vi.stubGlobal('fetch', fetchMock);

    expect(() => createHostF1Gateway({ basePath: '//foreign.invalid/api' })).toThrow(
      'Expected a local host gateway path',
    );
    expect(() => createHostF1Gateway({ basePath: 'https://evil.example/api' })).toThrow(
      'Expected a local host gateway path',
    );
    expect(() => createHostF1Gateway({ basePath: '/api?bypass=1' })).toThrow(
      'Expected a local host gateway path',
    );

    const gateway = createHostF1Gateway();
    await expect(
      gateway.gridWindow({ dealUuid: 'not-a-uuidv7', version: 'v1' }),
    ).rejects.toThrow('Invalid deal UUIDv7');
    await expect(
      gateway.gridWindow({ dealUuid: DEAL_D, version: 'v1', limit: 51 }),
    ).rejects.toThrow('limit must be between 1 and 50');
    await expect(
      gateway.formPreview({ dealUuid: DEAL_D, invoiceId: '../escape', version: 'v1' }),
    ).rejects.toThrow('Invalid invoice identifier');
    await expect(
      gateway.formPreview({
        dealUuid: DEAL_D,
        invoiceId: INV_B,
        version: 'v1',
        fields: ['invoiceId', 'vaulterRef'],
      }),
    ).rejects.toThrow("Preview field 'vaulterRef' is not allowed");
    await expect(
      gateway.getInvoiceScreen({ version: 'aifina.ui/v1' as 'aifina.ui/v2' }),
    ).rejects.toThrow("Unsupported UI schema version 'aifina.ui/v1'");
    expect(fetchMock).not.toHaveBeenCalled();

    // Non-JSON Content-Type rejected.
    fetchMock.mockResolvedValueOnce(
      new Response('<html>login</html>', {
        status: 200,
        headers: { 'content-type': 'text/html' },
      }),
    );
    await expect(gateway.getInvoiceScreen({ version: 'aifina.ui/v2' })).rejects.toThrow(
      'Unexpected response content type',
    );

    // 403 CSRF/Origin rejection from gateway.
    fetchMock.mockResolvedValueOnce(
      Response.json(
        { code: 'aifina.authz.denied', detail: 'ORIGIN_MISMATCH', status: 403 },
        { status: 403 },
      ),
    );
    await expect(gateway.gridWindow({ dealUuid: DEAL_D, version: 'v1' })).rejects.toMatchObject({
      status: 403,
      reason: 'ORIGIN_MISMATCH',
    });

    // Standalone transport stays separate and intact.
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify(gridWindowEnvelope([rowB()])), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    );
    const standalone = siblingF1InvoiceTransport(
      new AifinaApiClient('https://standalone.aifina.local', '2026-10-01', async () => 'standalone-tok'),
    );
    await standalone.gridWindow({ dealUuid: DEAL_D, limit: 10 });
    const standaloneHeaders = new Headers(fetchMock.mock.calls.at(-1)?.[1]?.headers);
    expect(fetchMock.mock.calls.at(-1)?.[0]).toBe(
      'https://standalone.aifina.local/api/v1/seams/sibling/invoice/grid-window',
    );
    expect(standaloneHeaders.get('X-Sibling-Token')).toBe('standalone-tok');
    expect(fetchMock.mock.calls.at(-1)?.[1]?.credentials).toBe('omit');
  });

  it('Z264: rejects manual memo, forbidden fields/actions, float money, stale snapshot, and mismatched org/role', () => {
    expect(() =>
      validateF1GridWindowPage(gridWindowEnvelope([rowB({ command: 'post' })]), {
        dealUuid: DEAL_D,
      }),
    ).toThrow('FORBIDDEN_F1_KEY:command');

    expect(() =>
      validateF1GridWindowPage(
        gridWindowEnvelope([rowB({ totalGross: { minor: 250000, currency: 'RUB' } })]),
        { dealUuid: DEAL_D },
      ),
    ).toThrow('aifina.core.money_minor_must_be_canonical_string');

    expect(() =>
      validateF1FormPreview(previewEnvelope({ schemaId: 'ledger.manual_memo' }), {
        dealUuid: DEAL_D,
        invoiceId: INV_B,
      }),
    ).toThrow('FORBIDDEN_F1_MANUAL_MEMO');

    expect(() =>
      validateF1FormPreview(previewEnvelope({ vaulterRef: 'vault://sha256/abc' }), {
        dealUuid: DEAL_D,
        invoiceId: INV_B,
      }),
    ).toThrow('Forbidden preview field: vaulterRef');

    expect(() =>
      validateF1FormPreview(previewEnvelope({ allowedActions: ['view', 'edit'] }), {
        dealUuid: DEAL_D,
        invoiceId: INV_B,
      }),
    ).toThrow('Response contains forbidden action');

    const screen = screenOk();
    const win = validateF1GridWindowPage(gridWindowEnvelope([rowB()]), { dealUuid: DEAL_D });
    const wrongSnapPreview = validateF1FormPreview(previewEnvelope({ snapshot: SNAP_2 }), {
      dealUuid: DEAL_D,
      invoiceId: INV_B,
    });
    expect(() =>
      reconcileF1ReadContext({ screen, window: win, preview: wrongSnapPreview }),
    ).toThrow('Preview snapshot differs from grid window');

    const wrongOrgWindow = validateF1GridWindowPage(gridWindowEnvelope([rowB()], { orgId: ORG_B }), {
      dealUuid: DEAL_D,
    });
    expect(() => reconcileF1ReadContext({ screen, window: wrongOrgWindow })).toThrow(
      'Grid window scope differs from screen schema',
    );
  });

  it('Z260/Z264: DealInvoices uses hostGateway without getSiblingToken/dispatchCommand, clears loading on error/abort, and discards late replies', async () => {
    const tokenSpy = vi.fn(async () => 'should-never-be-called');
    let releaseStale!: (page: ReturnType<typeof validateF1GridWindowPage>) => void;
    let shouldFail = true;
    const abortedSignals: boolean[] = [];

    const gateway: F1HostGateway = {
      async getInvoiceScreen(_input, signal) {
        if (signal) signal.addEventListener('abort', () => abortedSignals.push(true));
        return screenOk();
      },
      async listInvoices() {
        throw new Error('listInvoices unused in grid-window mode');
      },
      async getInvoice() {
        throw new Error('getInvoice unused');
      },
      async gridWindow(input, signal) {
        if (signal) signal.addEventListener('abort', () => abortedSignals.push(true));
        if (shouldFail) {
          throw new Error('HTTP 503');
        }
        if (input.dealUuid === DEAL_OTHER) {
          return new Promise((resolve) => {
            releaseStale = resolve;
          });
        }
        return validateF1GridWindowPage(gridWindowEnvelope([rowB()]), { dealUuid: DEAL_D });
      },
      async formPreview(input) {
        return validateF1FormPreview(
          previewEnvelope({ dealUuid: input.dealUuid, invoiceId: input.invoiceId }),
          { dealUuid: input.dealUuid, invoiceId: input.invoiceId },
        );
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    el.dealUuid = DEAL_D;
    el.getSiblingToken = tokenSpy;
    el.hostGateway = gateway;
    document.body.append(el);

    try {
      const root = el.shadowRoot!;
      // Error state: loading indicator cleared, retry visible, NO false empty message, create hidden.
      await vi.waitFor(() => expect(root.textContent).toContain('HTTP 503'));
      expect(el.isLoading).toBe(false);
      expect(el.hasAttribute('aria-busy')).toBe(false);
      expect(root.textContent).not.toContain('Счетов нет');
      expect(root.textContent).not.toContain('Счетов пока нет');
      const retryBtn = root.querySelector('button[data-retry="true"]') as HTMLButtonElement;
      expect(retryBtn.hidden).toBe(false);
      expect(root.textContent).not.toContain('Выставить счёт');
      expect(tokenSpy).not.toHaveBeenCalled();

      // Recovery on retry.
      shouldFail = false;
      retryBtn.click();
      await vi.waitFor(() => expect(root.textContent).toContain('№184'));
      expect(el.isLoading).toBe(false);
      expect(retryBtn.hidden).toBe(true);
      expect(root.textContent).toContain('Остаток 2\u00A0500,00 RUB');

      // Open invoice B via formPreview.
      await el.openInvoice(INV_B, '2');
      expect(el.selectedPreview?.balance?.minor).toBe('250000');
      expect(root.querySelector('[data-preview="true"]')?.textContent).toContain('Счёт №184');

      // Late response discard when switching deals.
      el.dealUuid = DEAL_OTHER;
      await vi.waitFor(() => expect(releaseStale).toBeTypeOf('function'));
      el.dealUuid = DEAL_D;
      await vi.waitFor(() => expect(root.textContent).toContain('№184'));
      expect(abortedSignals.length).toBeGreaterThanOrEqual(1);
      releaseStale(
        validateF1GridWindowPage(
          gridWindowEnvelope(
            [rowB({
              invoiceId: INV_A,
              number: '999',
              totalGross: { minor: '100', currency: 'RUB' },
              paid: { minor: '0', currency: 'RUB' },
              balance: { minor: '100', currency: 'RUB' },
            })],
            { dealUuid: DEAL_OTHER, orgId: ORG_A },
          ),
          { dealUuid: DEAL_OTHER },
        ),
      );
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(root.textContent).toContain('№184');
      expect(root.textContent).not.toContain('№999');
      expect(el.isLoading).toBe(false);
      expect(tokenSpy).not.toHaveBeenCalled();
    } finally {
      el.remove();
    }
  });

  it('Z264: FederatedAccountingSlot mounts read-only with hostGateway and blocks ledger.manual_memo', async () => {
    const fetchMock = vi.fn<typeof fetch>();
    vi.stubGlobal('fetch', fetchMock);
    const slot = document.createElement('section');
    document.body.append(slot);
    const gateway = createHostF1Gateway();

    const validSchema: UiSchemaV2 = {
      schemaVersion: 'aifina.ui/v2',
      schemaId: 'invoice',
      revisionId: parsePrefixedUlid(INV_B),
      title: 'Invoice read view',
      entityRef: 'sibling.invoice',
      brandOklch: ['0.62', '0.14', '245'],
      root: {
        id: 'page_1',
        component: 'AfPage',
        children: [
          {
            id: 'form_1',
            component: 'AfForm',
            children: [{ id: 'gross', component: 'AfField', fieldKind: 'money', label: 'Сумма' }],
          },
        ],
      },
    };

    const manualMemoSchema: UiSchemaV2 = { ...validSchema, schemaId: 'ledger.manual_memo' };
    expect(() =>
      mount(slot, {
        route: '/app/accounting/invoices/184',
        schema: manualMemoSchema,
        hostGateway: gateway,
        dealUuid: DEAL_D,
      }),
    ).toThrow('FORBIDDEN_F1_MANUAL_MEMO');

    let cleanup: (() => void) | undefined;
    try {
      await act(async () => {
        cleanup = mount(slot, {
          route: '/app/accounting/invoices/184',
          schema: validSchema,
          hostGateway: gateway,
          dealUuid: DEAL_D,
        });
      });
      const readonlyField = slot.querySelector('[data-af-component="AfField"]');
      expect(readonlyField?.getAttribute('aria-readonly')).toBe('true');
      expect(slot.querySelector('input')).toBeNull();
      expect(fetchMock).not.toHaveBeenCalled();
    } finally {
      await act(async () => cleanup?.());
      slot.remove();
    }
  });
});
