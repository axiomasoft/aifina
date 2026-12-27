// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { DealInvoices } from './dealInvoices';
import { mount } from '../federation/FederatedAccountingSlot';
import {
  parsePrefixedUlid,
  validateSiblingInvoiceScreenV2,
  type UiSchemaV2,
} from '../transport/apiClient';
import {
  validateF1FormPreview,
  validateF1GridWindowPage,
  type F1HostGateway,
} from '../transport/f1HostGateway';

const DEAL_D = '01963a80-7c10-7000-8000-0000000000da';
const ORG_A = 'org_01J00000000000000000000001';
const ROLE_MGR = 'manager';
const INV_B = 'doc_01J00000000000000000000184';
const SNAP_1 = 'v1:12:0123456789abcdef01234567';
const SNAP_2 = 'v1:13:fedcba9876543210fedcba98';

function makeScreen() {
  return validateSiblingInvoiceScreenV2({
    schema: 'aifina.ui/v2',
    catalogVersion: 'aifina.ui/v2',
    version: 'v1',
    orgId: ORG_A,
    role: ROLE_MGR,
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
    allowedActions: ['view', 'open'],
  });
}

function makeWindowPage(rows: unknown[], snapshot = SNAP_1) {
  return validateF1GridWindowPage(
    {
      data: {
        dealUuid: DEAL_D,
        orgId: ORG_A,
        role: ROLE_MGR,
        snapshot,
        version: 'v1',
        rows,
      },
      meta: { nextCursor: null },
    },
    { dealUuid: DEAL_D },
  );
}

function makeRowB() {
  return {
    invoiceId: INV_B,
    number: '184',
    date: '2026-12-26',
    status: 'POSTED',
    totalGross: { minor: '250000', currency: 'RUB' },
    paid: { minor: '0', currency: 'RUB' },
    balance: { minor: '250000', currency: 'RUB' },
    currency: 'RUB',
    revision: 'r12',
    version: 'v1',
  };
}

function makeGateway(overrides?: Partial<F1HostGateway>): F1HostGateway {
  return {
    getInvoiceScreen: vi.fn(async () => makeScreen()),
    gridWindow: vi.fn(async () => makeWindowPage([makeRowB()], SNAP_1)),
    formPreview: vi.fn(async () =>
      validateF1FormPreview(
        {
          data: {
            dealUuid: DEAL_D,
            invoiceId: INV_B,
            orgId: ORG_A,
            role: ROLE_MGR,
            snapshot: SNAP_1,
            revision: 'r12',
            version: 'v1',
            number: '184',
            date: '2026-12-26',
            status: 'POSTED',
            currency: 'RUB',
            totalGross: { minor: '250000', currency: 'RUB' },
            paid: { minor: '0', currency: 'RUB' },
            balance: { minor: '250000', currency: 'RUB' },
            allowedActions: ['view', 'open'],
          },
        },
        { dealUuid: DEAL_D, invoiceId: INV_B },
      ),
    ),
    listInvoices: vi.fn(),
    getInvoice: vi.fn(),
    ...overrides,
  };
}

describe('C40b Z285/Z295 separate widget navigation from confirmInvoice/dispatchCommand', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    document.body.replaceChildren();
  });

  it('F2 profile renders "Открыть форму" and never calls confirmInvoice or dispatchCommand even when configured', async () => {
    const fetchSpy = vi.fn(async (_url: string, init?: RequestInit) => {
      expect(init?.method ?? 'GET').toBe('GET');
      return Response.json({
        data: { orgId: ORG_A, dealUuid: DEAL_D, invoices: [] },
        meta: { nextCursor: null },
      });
    });
    vi.stubGlobal('fetch', fetchSpy);

    const confirmSpy = vi.fn(async () => ({ directionId: 'dir', document: {} }));
    const openFormEvents: CustomEvent[] = [];

    const el = new DealInvoices();
    el.setAttribute('profile', 'f2');
    el.dealUuid = DEAL_D;
    el.confirmInvoice = confirmSpy;
    el.getSiblingToken = async () => 'tok-1';
    el.addEventListener('aifina:open-invoice-form', (ev) => openFormEvents.push(ev as CustomEvent));
    document.body.append(el);

    await vi.waitFor(() => expect(fetchSpy).toHaveBeenCalledTimes(1));

    const openBtn = el.shadowRoot?.querySelector<HTMLButtonElement>('[data-open-form="true"]');
    expect(openBtn).not.toBeNull();
    expect(openBtn?.textContent).toBe('Открыть форму');
    expect(el.shadowRoot?.textContent).not.toContain('Выставить счёт');
    expect(el.shadowRoot?.textContent).not.toContain('В бухгалтерию');

    openBtn!.click();
    expect(openFormEvents).toHaveLength(1);
    expect(openFormEvents[0]!.detail).toEqual({
      dealUuid: DEAL_D,
      mode: 'read',
      orgId: ORG_A,
      effectsCount: 0,
    });

    // Even direct invocation of internal issue() must not call confirmInvoice or POST.
    await (el as unknown as { issue: () => Promise<void> }).issue();
    expect(confirmSpy).not.toHaveBeenCalled();
    expect(fetchSpy).toHaveBeenCalledTimes(1);

    // Replacing provider while open resets cleanly with zero writes.
    el.getSiblingToken = async () => 'tok-2';
    await vi.waitFor(() => expect(fetchSpy).toHaveBeenCalledTimes(2));
    expect(confirmSpy).not.toHaveBeenCalled();
  });

  it('hostGateway mode opens read-only preview/form for invoice b (250000 RUB, r12) and resets cleanly on provider swap', async () => {
    const confirmSpy = vi.fn(async () => ({ directionId: 'dir' }));
    const openFormEvents: CustomEvent[] = [];
    const gw1 = makeGateway();
    const gw2 = makeGateway({
      gridWindow: vi.fn(async () => makeWindowPage([], SNAP_2)),
    });

    const el = new DealInvoices();
    el.dealUuid = DEAL_D;
    el.confirmInvoice = confirmSpy;
    el.hostGateway = gw1;
    el.addEventListener('aifina:open-invoice-form', (ev) => openFormEvents.push(ev as CustomEvent));
    document.body.append(el);

    await vi.waitFor(() => expect(el.f1RowCount).toBe(1));
    const rowFormBtn = el.shadowRoot?.querySelector<HTMLButtonElement>('[data-open-invoice-form="true"]');
    expect(rowFormBtn).not.toBeNull();
    expect(rowFormBtn?.textContent).toBe('Открыть форму');

    // Open preview and check 250000 / r12
    const preview = await el.openInvoice(INV_B, 'r12');
    expect(preview?.balance?.minor).toBe('250000');
    expect(el.selectedPreview?.revision).toBe('r12');

    // Row "Открыть форму" emits pure read navigation with zero writes
    rowFormBtn!.click();
    expect(openFormEvents).toHaveLength(1);
    expect(openFormEvents[0]!.detail).toMatchObject({
      dealUuid: DEAL_D,
      invoiceId: INV_B,
      revision: 'r12',
      mode: 'read',
      effectsCount: 0,
    });
    expect(confirmSpy).not.toHaveBeenCalled();

    // Swap hostGateway while preview is open -> clears preview immediately with zero confirmInvoice calls
    el.hostGateway = gw2;
    expect(el.selectedPreview).toBeUndefined();
    expect(el.shadowRoot?.querySelector<HTMLElement>('[data-preview="true"]')?.hidden).toBe(true);
    await vi.waitFor(() => expect(el.registerState).toBe('empty_confirmed'));
    expect(confirmSpy).not.toHaveBeenCalled();
  });

  it('FederatedAccountingSlot.mount forces readOnly under profile="f2" even with getSiblingToken', async () => {
    const fetchSpy = vi.fn(async () =>
      Response.json({ rows: [], pinnedFooterRows: [], queryEpoch: 1, pinnedWatermark: '1', cursor: null }),
    );
    vi.stubGlobal('fetch', fetchSpy);

    const schema: UiSchemaV2 = {
      schemaVersion: 'aifina.ui/v2',
      schemaId: 'invoice',
      revisionId: parsePrefixedUlid(INV_B),
      title: 'Accounting',
      entityRef: 'invoice',
      brandOklch: ['a', 'b', 'c'],
      root: {
        id: 'screen',
        component: 'AfPage',
        title: 'Server invoice form',
        children: [{ id: 'form', component: 'AfForm', children: [{ id: 'gross', component: 'AfField', fieldKind: 'money' }] }],
      },
    };
    const slot = document.createElement('section');
    document.body.append(slot);
    const cleanup = mount(slot, {
      route: '/app/accounting/invoices/184',
      schema,
      getSiblingToken: async () => 'tok-f2',
      profile: 'f2',
    });
    try {
      expect(slot.querySelector('[data-route]')?.getAttribute('data-route')).toBe('/app/accounting/invoices/184');
      const input = slot.querySelector('input');
      if (input) {
        input.value = '250000';
        input.dispatchEvent(new Event('input', { bubbles: true }));
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      }
      await new Promise((r) => setTimeout(r, 10));
      for (const call of fetchSpy.mock.calls as unknown as Array<[string, RequestInit?]>) {
        expect(call[1]?.method ?? 'GET').not.toBe('POST');
      }
    } finally {
      cleanup();
    }
  });
});
