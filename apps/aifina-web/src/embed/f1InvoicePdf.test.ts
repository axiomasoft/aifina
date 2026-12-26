// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DealInvoices } from './dealInvoices';
import {
  F1_CONTRACT_VERSION,
  F1_UI_SCHEMA_VERSION,
  parseMoneyDto,
  type SiblingInvoiceScreenV2,
} from '../transport/apiClient';
import {
  type F1HostGateway,
  type F1InvoiceFormPreview,
  type F1InvoiceGridWindowPage,
  type F1InvoicePdfResponse,
} from '../transport/f1HostGateway';

const DEAL_D = '01963a80-7c10-7000-8000-0000000000da';
const ORG = 'org_01J00000000000000000000001';
const ROLE = 'role_chief_accountant';
const INV_A = 'doc_00000000000000000000000183';
const INV_B = 'doc_00000000000000000000000184';
const PDF_B_BYTES = new TextEncoder().encode(
  '%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n% Invoice B 184 verified\n%%EOF\n',
);

function makeScreen(allowedActions: readonly string[] = ['view', 'open', 'pdf']): SiblingInvoiceScreenV2 {
  return {
    schema: F1_UI_SCHEMA_VERSION,
    catalogVersion: F1_UI_SCHEMA_VERSION,
    version: F1_CONTRACT_VERSION,
    orgId: ORG,
    role: ROLE,
    revision: 'rev_0001',
    fields: ['invoiceId', 'number', 'date', 'status', 'totalGross', 'paid', 'balance', 'currency', 'version', 'revision', 'snapshot', 'allowedActions'],
    allowedActions,
  };
}

function makeWindow(): F1InvoiceGridWindowPage {
  return {
    dealUuid: DEAL_D,
    orgId: ORG,
    role: ROLE,
    snapshot: 'v1:7:snap1',
    version: F1_CONTRACT_VERSION,
    rows: [
      {
        invoiceId: INV_B,
        number: '184',
        date: '2026-12-16',
        status: 'POSTED',
        totalGross: parseMoneyDto({ minor: '250000', currency: 'RUB' }),
        paid: parseMoneyDto({ minor: '0', currency: 'RUB' }),
        balance: parseMoneyDto({ minor: '250000', currency: 'RUB' }),
        currency: 'RUB',
        revision: '2',
        version: F1_CONTRACT_VERSION,
      },
    ],
    nextCursor: null,
  };
}

function makePreview(allowedActions: readonly string[] = ['view', 'open', 'pdf']): F1InvoiceFormPreview {
  return {
    dealUuid: DEAL_D,
    orgId: ORG,
    role: ROLE,
    snapshot: 'v1:7:snap1',
    invoiceId: INV_B,
    revision: '2',
    version: F1_CONTRACT_VERSION,
    number: '184',
    date: '2026-12-16',
    status: 'POSTED',
    totalGross: parseMoneyDto({ minor: '250000', currency: 'RUB' }),
    paid: parseMoneyDto({ minor: '0', currency: 'RUB' }),
    balance: parseMoneyDto({ minor: '250000', currency: 'RUB' }),
    currency: 'RUB',
    allowedActions,
  };
}

function makePdf(overrides: Partial<F1InvoicePdfResponse> = {}): F1InvoicePdfResponse {
  return {
    dealUuid: DEAL_D,
    invoiceId: INV_B,
    contentType: 'application/pdf',
    bytes: PDF_B_BYTES,
    sha256Hex: null,
    revision: '2',
    snapshot: 'v1:7:snap1',
    ...overrides,
  };
}

describe('C20b Z265 DealInvoices F1 PDF viewer', () => {
  const createdUrls: string[] = [];
  const revokedUrls: string[] = [];
  let seq = 0;

  beforeEach(() => {
    createdUrls.length = 0;
    revokedUrls.length = 0;
    seq = 0;
    vi.stubGlobal(
      'URL',
      Object.assign(URL, {
        createObjectURL: vi.fn(() => {
          const u = `blob:https://crm.local/w-${++seq}`;
          createdUrls.push(u);
          return u;
        }),
        revokeObjectURL: vi.fn((u: string) => {
          revokedUrls.push(u);
        }),
      }),
    );
  });

  afterEach(() => {
    document.body.replaceChildren();
    vi.unstubAllGlobals();
  });

  it('shows PDF button only when allowed, opens inline blob object, revokes on close, and keeps zero vault:// links', async () => {
    const getInvoicePdf = vi.fn(async () => makePdf());
    const gw: F1HostGateway = {
      getInvoiceScreen: vi.fn(async () => makeScreen()),
      listInvoices: vi.fn(async () => { throw new Error('unused'); }),
      getInvoice: vi.fn(async () => { throw new Error('unused'); }),
      gridWindow: vi.fn(async () => makeWindow()),
      formPreview: vi.fn(async () => makePreview()),
      getInvoicePdf,
    };
    const el = new DealInvoices();
    el.dealUuid = DEAL_D;
    el.hostGateway = gw;
    document.body.append(el);
    await el.refresh();
    await el.openInvoice(INV_B, '2');

    const root = el.shadowRoot!;
    expect(root.querySelector('[data-open-pdf]')).not.toBeNull();
    expect(root.innerHTML).not.toContain('vault://');

    expect(await el.openInvoicePdf(INV_B, '2')).toBe(true);
    const obj = root.querySelector('object[type="application/pdf"]');
    expect(obj?.getAttribute('data')).toBe('blob:https://crm.local/w-1');

    el.closePdfViewer();
    expect(revokedUrls).toEqual(['blob:https://crm.local/w-1']);
    expect(root.querySelector('object')).toBeNull();
  });

  it('rejects wrong attachment A, vault:// payload, and hides PDF button when denied', async () => {
    const getInvoicePdf = vi.fn<NonNullable<F1HostGateway['getInvoicePdf']>>();
    const gw: F1HostGateway = {
      getInvoiceScreen: vi.fn(async () => makeScreen()),
      listInvoices: vi.fn(async () => { throw new Error('unused'); }),
      getInvoice: vi.fn(async () => { throw new Error('unused'); }),
      gridWindow: vi.fn(async () => makeWindow()),
      formPreview: vi.fn(async () => makePreview()),
      getInvoicePdf,
    };
    const el = new DealInvoices();
    el.dealUuid = DEAL_D;
    el.hostGateway = gw;
    document.body.append(el);
    await el.refresh();
    await el.openInvoice(INV_B, '2');

    getInvoicePdf.mockResolvedValueOnce(makePdf({ invoiceId: INV_A }));
    expect(await el.openInvoicePdf(INV_B, '2')).toBe(false);
    expect(createdUrls).toHaveLength(0);

    getInvoicePdf.mockResolvedValueOnce(makePdf({ bytes: new TextEncoder().encode('%PDF-1.4\nvault://secret\n%%EOF') }));
    expect(await el.openInvoicePdf(INV_B, '2')).toBe(false);
    expect(createdUrls).toHaveLength(0);
    expect(el.shadowRoot!.innerHTML).not.toContain('vault://');

    // No PDF action -> hides button and shows explanation pointing to responsible person.
    const noPdfGw: F1HostGateway = {
      ...gw,
      getInvoiceScreen: vi.fn(async () => makeScreen(['view', 'open'])),
      formPreview: vi.fn(async () => makePreview(['view', 'open'])),
    };
    el.hostGateway = noPdfGw;
    await el.refresh();
    await el.openInvoice(INV_B, '2');
    expect(el.shadowRoot!.querySelector('[data-open-pdf]')).toBeNull();
    expect(el.shadowRoot!.querySelector('[data-pdf-unavailable]')?.textContent).toContain('ответственного');
  });

  it('aborts in-flight stream and revokes object URL on disconnect', async () => {
    let resolveLate!: (val: F1InvoicePdfResponse) => void;
    const getInvoicePdf = vi.fn(() => new Promise<F1InvoicePdfResponse>((resolve) => { resolveLate = resolve; }));
    const gw: F1HostGateway = {
      getInvoiceScreen: vi.fn(async () => makeScreen()),
      listInvoices: vi.fn(async () => { throw new Error('unused'); }),
      getInvoice: vi.fn(async () => { throw new Error('unused'); }),
      gridWindow: vi.fn(async () => makeWindow()),
      formPreview: vi.fn(async () => makePreview()),
      getInvoicePdf,
    };
    const el = new DealInvoices();
    el.dealUuid = DEAL_D;
    el.hostGateway = gw;
    document.body.append(el);
    await el.refresh();
    await el.openInvoice(INV_B, '2');

    const pending = el.openInvoicePdf(INV_B, '2');
    const signal = (getInvoicePdf.mock.calls[0] as unknown as [unknown, AbortSignal])[1];
    el.abortPdfViewer();
    expect(signal.aborted).toBe(true);
    resolveLate(makePdf());
    expect(await pending).toBe(false);
    expect(createdUrls).toHaveLength(0);

    getInvoicePdf.mockResolvedValueOnce(makePdf());
    expect(await el.openInvoicePdf(INV_B, '2')).toBe(true);
    el.remove();
    expect(revokedUrls).toEqual(['blob:https://crm.local/w-1']);
  });
});
