// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  AifinaApiClient,
  createF1InvoiceOpenTarget,
  validateSiblingInvoiceScreenV2,
  type F1InvoiceOpenTarget,
  type SiblingInvoiceScreenV2,
} from '../transport/apiClient';
import {
  F1HostGatewayError,
  createHostF1Gateway,
  validateF1FormPreview,
  validateF1GridWindowPage,
  type F1HostGateway,
} from '../transport/f1HostGateway';
import { DealInvoices } from './dealInvoices';

const DEAL_D = '01963a80-7c10-7000-8000-0000000000d1';
const DEAL_OTHER = '01963a80-7c10-7000-8000-0000000000d2';
const ORG_A = 'org_01J00000000000000000000001';
const ORG_B = 'org_01J00000000000000000000002';
const INV_A = 'doc_01J00000000000000000000183';
const INV_B = 'doc_01J00000000000000000000184';
const INV_B_SAME_DEAL_DUP = 'doc_01J00000000000000000000284';
const INV_OTHER_DEAL_DUP = 'doc_01J00000000000000000099184';
const SNAP_1 = 'v1:7:0123456789abcdef01234567';
const SNAP_2 = 'v1:8:fedcba9876543210fedcba98';

function screenOk(overrides: Partial<SiblingInvoiceScreenV2> = {}): SiblingInvoiceScreenV2 {
  return validateSiblingInvoiceScreenV2({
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
  });
}

function makeRow(
  idx: number,
  overrides: {
    invoiceId?: string;
    number?: string;
    date?: string;
    status?: string;
    totalMinor?: string;
    paidMinor?: string;
    balanceMinor?: string;
    revision?: string;
    currency?: string;
  } = {},
) {
  const totalMinor = overrides.totalMinor ?? '10000';
  const paidMinor = overrides.paidMinor ?? '0';
  const balanceMinor =
    overrides.balanceMinor ?? (BigInt(totalMinor) - BigInt(paidMinor)).toString();
  const currency = overrides.currency ?? 'RUB';
  return {
    invoiceId: overrides.invoiceId ?? `doc_01J0000000000000000000${String(idx).padStart(4, '0')}`,
    number: overrides.number ?? String(idx),
    date: overrides.date ?? '2026-12-16',
    status: overrides.status ?? 'POSTED',
    totalGross: { minor: totalMinor, currency },
    paid: { minor: paidMinor, currency },
    balance: { minor: balanceMinor, currency },
    currency,
    revision: overrides.revision ?? '1',
    version: 'v1',
  };
}

function windowPage(rows: unknown[], nextCursor: string | null = null, snapshot = SNAP_1, role = 'manager', orgId = ORG_A) {
  return validateF1GridWindowPage(
    {
      data: { dealUuid: DEAL_D, orgId, role, snapshot, version: 'v1', rows },
      meta: { nextCursor },
    },
    { dealUuid: DEAL_D },
  );
}

function previewFor(
  row: ReturnType<typeof makeRow>,
  overrides: Record<string, unknown> = {},
  dealUuid = DEAL_D,
) {
  return validateF1FormPreview(
    {
      data: {
        dealUuid,
        orgId: ORG_A,
        role: 'manager',
        snapshot: SNAP_1,
        ...row,
        allowedActions: ['view', 'open', 'pdf'],
        ...overrides,
      },
      meta: { nextCursor: null },
    },
    { dealUuid, invoiceId: String(overrides['invoiceId'] ?? row.invoiceId) },
  );
}

function buildRows52() {
  return Array.from({ length: 52 }, (_, i) => {
    const idx = i + 1;
    if (idx === 1) {
      return makeRow(1, {
        invoiceId: INV_A,
        number: '183',
        date: '2026-12-15',
        status: 'PARTIAL',
        totalMinor: '1000000',
        paidMinor: '700000',
        revision: '3',
      });
    }
    if (idx === 2) {
      return makeRow(2, {
        invoiceId: INV_B,
        number: '184',
        date: '2026-12-16',
        status: 'POSTED',
        totalMinor: '250000',
        paidMinor: '0',
        revision: '2',
      });
    }
    if (idx === 3) {
      // Second document in deal D sharing the same number '184' with a distinct invoiceId.
      return makeRow(3, {
        invoiceId: INV_B_SAME_DEAL_DUP,
        number: '184',
        date: '2026-12-16',
        status: 'POSTED',
        totalMinor: '990000',
        paidMinor: '100000',
        revision: '5',
      });
    }
    if (idx === 52) {
      // Row past the 50-row boundary sharing the same number '184' with a distinct invoiceId.
      return makeRow(52, {
        invoiceId: INV_OTHER_DEAL_DUP,
        number: '184',
        date: '2026-12-17',
        status: 'POSTED',
        totalMinor: '500000',
        paidMinor: '100000',
        revision: '7',
      });
    }
    return makeRow(idx, { number: `N-${idx}` });
  });
}

describe('C19c typed row open event, Enter/button targeting, and drift recovery (Z262, Z264)', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('Z262: dispatches single typed aifina:open-invoice for b by button and Enter without generic link, matching standalone Aifina', async () => {
    const rows52 = buildRows52();
    const previewCalls: Array<{ dealUuid: string; invoiceId: string; revision?: string }> = [];
    const fetchMock = vi.fn<typeof fetch>();
    vi.stubGlobal('fetch', fetchMock);

    // Standalone Aifina v1 detail read on the same version for parity check (Z262).
    const rowB = rows52[1]!;
    fetchMock.mockResolvedValueOnce(
      Response.json({
        data: {
          dealUuid: DEAL_D,
          orgId: ORG_A,
          role: 'manager',
          snapshot: SNAP_1,
          ...rowB,
          allowedActions: ['view', 'open', 'pdf'],
        },
        meta: { nextCursor: null },
      }),
    );
    const standalone = await createHostF1Gateway().getInvoice({
      dealUuid: DEAL_D,
      invoiceId: INV_B,
      version: 'v1',
      revision: '2',
      snapshot: SNAP_1,
    });

    const gateway: F1HostGateway = {
      async getInvoiceScreen() {
        return screenOk();
      },
      async listInvoices() {
        throw new Error('unused');
      },
      async getInvoice() {
        throw new Error('unused');
      },
      async gridWindow(input) {
        if (!input.cursor) return windowPage(rows52.slice(0, 50), 'cur_2');
        return windowPage(rows52.slice(50, 52), null);
      },
      async formPreview(input) {
        previewCalls.push({
          dealUuid: input.dealUuid,
          invoiceId: input.invoiceId,
          ...(input.revision !== undefined ? { revision: input.revision } : {}),
        });
        const match = rows52.find((r) => r.invoiceId === input.invoiceId)!;
        return previewFor(match, {}, input.dealUuid);
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    const opened: F1InvoiceOpenTarget[] = [];
    const genericNav = vi.fn();
    el.addEventListener('aifina:open-invoice', (e) => {
      opened.push((e as CustomEvent<F1InvoiceOpenTarget>).detail);
    });
    el.addEventListener('aifina:open-full-ledger', genericNav);
    el.dealUuid = DEAL_D;
    el.hostGateway = gateway;
    document.body.append(el);

    try {
      const root = el.shadowRoot!;
      await vi.waitFor(() => expect(el.registerState).toBe('ready'));
      expect(el.f1RowCount).toBe(52);

      // Generic link ('В бухгалтерию') and write button ('Выставить счёт') are removed in F1 mode.
      expect(root.textContent).not.toContain('В бухгалтерию');
      expect(root.textContent).not.toContain('Выставить счёт');
      expect(root.querySelector('a')).toBeNull();

      // Verify exact balances for A, B, same-deal duplicate №184, and >50 duplicate №184.
      const liA = root.querySelector(`li[data-invoice-id="${INV_A}"]`) as HTMLLIElement;
      const liB = root.querySelector(`li[data-invoice-id="${INV_B}"]`) as HTMLLIElement;
      const liDupSame = root.querySelector(`li[data-invoice-id="${INV_B_SAME_DEAL_DUP}"]`) as HTMLLIElement;
      const liDup52 = root.querySelector(`li[data-invoice-id="${INV_OTHER_DEAL_DUP}"]`) as HTMLLIElement;
      expect(liA.getAttribute('data-balance-minor')).toBe('300000');
      expect(liB.getAttribute('data-balance-minor')).toBe('250000');
      expect(liDupSame.getAttribute('data-balance-minor')).toBe('890000');
      expect(liDup52.getAttribute('data-balance-minor')).toBe('400000');

      // 1. Click button on second row (B) -> exactly 1 preview call and 1 typed open event targeting b.
      const openBtnB = liB.querySelector('button')!;
      openBtnB.click();
      await vi.waitFor(() => expect(opened).toHaveLength(1));
      expect(previewCalls).toEqual([{ dealUuid: DEAL_D, invoiceId: INV_B, revision: '2' }]);
      expect(opened[0]).toEqual({
        kind: 'invoice',
        dealUuid: DEAL_D,
        invoiceId: INV_B,
        orgId: ORG_A,
        role: 'manager',
        snapshot: SNAP_1,
        revision: '2',
        version: 'v1',
      });
      expect(genericNav).not.toHaveBeenCalled();

      // Reconcile preview against standalone Aifina v1 detail on the same version (Z262).
      expect(el.selectedPreview?.invoiceId).toBe(standalone.invoiceId);
      expect(el.selectedPreview?.number).toBe(standalone.number);
      expect(el.selectedPreview?.date).toBe(standalone.date);
      expect(el.selectedPreview?.status).toBe(standalone.status);
      expect(el.selectedPreview?.currency).toBe(standalone.currency);
      expect(el.selectedPreview?.totalGross).toEqual(standalone.totalGross);
      expect(el.selectedPreview?.paid).toEqual(standalone.paid);
      expect(el.selectedPreview?.balance).toEqual(standalone.balance);
      expect(el.selectedPreview?.revision).toBe(standalone.revision);

      // Return to list restores focus to row B.
      const backToListBtn = root.querySelector('button[data-return-list="true"]') as HTMLButtonElement;
      backToListBtn.click();
      expect(root.activeElement).toBe(liB);

      // 2. Pressing Enter on the row element itself dispatches ONE event for b.
      liB.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      // Repeated keydown ignored.
      liB.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, repeat: true }));
      // Enter originating on child button ignored by li keydown listener (avoids double-fire).
      openBtnB.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      await vi.waitFor(() => expect(opened).toHaveLength(2));
      expect(previewCalls).toHaveLength(2);
      expect(opened[1]?.invoiceId).toBe(INV_B);

      // 3. Selecting the second same-named document №184 targets its distinct invoiceId, not B.
      liDupSame.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      await vi.waitFor(() => expect(opened).toHaveLength(3));
      expect(opened[2]?.invoiceId).toBe(INV_B_SAME_DEAL_DUP);
      expect(opened[2]?.revision).toBe('5');
      expect(el.selectedPreview?.balance?.minor).toBe('890000');

      // 4. Selecting the duplicate №184 beyond row 50 targets INV_OTHER_DEAL_DUP strictly by invoiceId.
      liDup52.querySelector('button')!.click();
      await vi.waitFor(() => expect(opened).toHaveLength(4));
      expect(opened[3]?.invoiceId).toBe(INV_OTHER_DEAL_DUP);
      expect(opened[3]?.revision).toBe('7');
      expect(el.selectedPreview?.balance?.minor).toBe('400000');
      expect(genericNav).not.toHaveBeenCalled();

      // Standalone legacy AifinaApiClient import remains untouched.
      expect(typeof AifinaApiClient).toBe('function');
    } finally {
      el.remove();
    }
  });

  it('forbids opening without a valid receiver or when screen/action forbids open, and deduplicates in-flight open', async () => {
    expect(() =>
      createF1InvoiceOpenTarget({
        dealUuid: '',
        invoiceId: INV_B,
        orgId: ORG_A,
        role: 'manager',
        snapshot: SNAP_1,
        revision: '2',
        version: 'v1',
      }),
    ).toThrow('INVALID_F1_DEAL_TARGET');
    expect(() =>
      createF1InvoiceOpenTarget({
        dealUuid: DEAL_D,
        invoiceId: '   ',
        orgId: ORG_A,
        role: 'manager',
        snapshot: SNAP_1,
        revision: '2',
        version: 'v1',
      }),
    ).toThrow('INVALID_F1_INVOICE_TARGET');
    expect(() =>
      createF1InvoiceOpenTarget({
        dealUuid: DEAL_D,
        invoiceId: INV_B,
        orgId: '',
        role: 'manager',
        snapshot: SNAP_1,
        revision: '2',
        version: 'v1',
      }),
    ).toThrow('MISSING_F1_TARGET_SCOPE');

    let previewCalls = 0;
    let releasePreview!: (value: ReturnType<typeof previewFor>) => void;
    let actions: readonly string[] = ['view', 'open'];
    const rowB = makeRow(2, {
      invoiceId: INV_B,
      number: '184',
      date: '2026-12-16',
      totalMinor: '250000',
      paidMinor: '0',
      revision: '2',
    });

    const gateway: F1HostGateway = {
      async getInvoiceScreen() {
        return screenOk({ allowedActions: actions });
      },
      async listInvoices() {
        throw new Error('unused');
      },
      async getInvoice() {
        throw new Error('unused');
      },
      async gridWindow() {
        return windowPage([rowB]);
      },
      async formPreview() {
        previewCalls++;
        return new Promise((resolve) => {
          releasePreview = resolve;
        });
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    const opened: F1InvoiceOpenTarget[] = [];
    el.addEventListener('aifina:open-invoice', (e) => {
      opened.push((e as CustomEvent<F1InvoiceOpenTarget>).detail);
    });
    el.dealUuid = DEAL_D;
    el.hostGateway = gateway;
    document.body.append(el);
    try {
      await vi.waitFor(() => expect(el.registerState).toBe('ready'));

      // Missing/invalid invoiceId calls zero gateway requests and emits zero events.
      expect(await el.openInvoice('')).toBeUndefined();
      expect(await el.openInvoice('   ')).toBeUndefined();
      expect(await el.openInvoice('../escape')).toBeUndefined();
      expect(previewCalls).toBe(0);
      expect(opened).toHaveLength(0);

      // Duplicate rapid click on the same row while loading sends only ONE request.
      const liB = el.shadowRoot!.querySelector(`li[data-invoice-id="${INV_B}"]`)!;
      const btnB = liB.querySelector('button')!;
      btnB.click();
      btnB.click();
      await vi.waitFor(() => expect(previewCalls).toBe(1));
      releasePreview(previewFor(rowB));
      await vi.waitFor(() => expect(opened).toHaveLength(1));
      expect(el.isLoading).toBe(false);

      // Screen with ['view'] only disables Open button and prevents open-invoice event.
      actions = ['view'];
      await el.refresh();
      const btnViewOnly = el.shadowRoot!.querySelector(`li[data-invoice-id="${INV_B}"] button`) as HTMLButtonElement;
      expect(btnViewOnly.disabled).toBe(true);
      el.shadowRoot!
        .querySelector(`li[data-invoice-id="${INV_B}"]`)!
        .dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      expect(previewCalls).toBe(1);
      expect(opened).toHaveLength(1);
    } finally {
      el.remove();
    }
  });

  it('Z264: rejects tampered screen/preview, clears data and scope on version or role drift, offers return, and recovers cleanly', async () => {
    // Reject unknown top-level screen keys, manual memo, missing scope, and bad preview arithmetic.
    expect(() =>
      validateSiblingInvoiceScreenV2({
        ...screenOk(),
        extraForeignKey: 'bad',
      }),
    ).toThrow('FORBIDDEN_INVOICE_SCREEN_KEY:extraForeignKey');
    expect(() =>
      validateSiblingInvoiceScreenV2({
        ...screenOk(),
        orgId: '',
      }),
    ).toThrow('MISSING_SCREEN_FIELD:orgId');
    expect(() =>
      validateSiblingInvoiceScreenV2({
        ...screenOk(),
        version: 'v0',
      }),
    ).toThrow('UNSUPPORTED_UI_SCHEMA_VERSION');
    expect(() =>
      validateF1FormPreview(
        {
          data: {
            dealUuid: DEAL_D,
            orgId: ORG_A,
            role: 'manager',
            snapshot: SNAP_1,
            ...makeRow(2, { invoiceId: INV_B, totalMinor: '250000', paidMinor: '0', balanceMinor: '249999' }),
          },
          meta: { nextCursor: null },
        },
        { dealUuid: DEAL_D, invoiceId: INV_B },
      ),
    ).toThrow('Invoice balance mismatch');

    const rowA = makeRow(1, {
      invoiceId: INV_A,
      number: '183',
      date: '2026-12-15',
      status: 'PARTIAL',
      totalMinor: '1000000',
      paidMinor: '700000',
      revision: '3',
    });
    const rowB = makeRow(2, {
      invoiceId: INV_B,
      number: '184',
      date: '2026-12-16',
      status: 'POSTED',
      totalMinor: '250000',
      paidMinor: '0',
      revision: '2',
    });

    type PreviewMode =
      | 'ok'
      | 'drift_balance'
      | 'drift_revision'
      | 'drift_role'
      | 'drift_org'
      | 'drift_deal'
      | 'stale_snapshot'
      | 'revoked_403'
      | 'recover_without_b';
    let mode: PreviewMode = 'drift_balance';
    let writeCount = 0;

    const gateway: F1HostGateway = {
      async getInvoiceScreen() {
        return screenOk();
      },
      async listInvoices() {
        throw new Error('unused');
      },
      async getInvoice() {
        writeCount++;
        throw new Error('unused');
      },
      async gridWindow() {
        if (mode === 'recover_without_b') {
          return windowPage([rowA], null, SNAP_2);
        }
        return windowPage([rowA, rowB], null, SNAP_1);
      },
      async formPreview(input) {
        if (mode === 'revoked_403') {
          throw new F1HostGatewayError('denied', 403, 'aifina.authz.denied');
        }
        if (mode === 'drift_balance') {
          // Valid internal arithmetic, but mutated relative to admitted row B.
          return previewFor(rowB, {
            totalGross: { minor: '260000', currency: 'RUB' },
            balance: { minor: '260000', currency: 'RUB' },
          });
        }
        if (mode === 'drift_revision') {
          return previewFor(rowB, { revision: '9' });
        }
        if (mode === 'drift_role') {
          return previewFor(rowB, { role: 'viewer' });
        }
        if (mode === 'drift_org') {
          return previewFor(rowB, { orgId: ORG_B });
        }
        if (mode === 'drift_deal') {
          return previewFor(rowB, {}, DEAL_OTHER);
        }
        if (mode === 'stale_snapshot') {
          return previewFor(rowB, { snapshot: SNAP_2 });
        }
        return previewFor(rowB, {}, input.dealUuid);
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    const opened: F1InvoiceOpenTarget[] = [];
    const returns: Array<{ dealUuid: string; invoiceId?: string }> = [];
    el.addEventListener('aifina:open-invoice', (e) => {
      opened.push((e as CustomEvent<F1InvoiceOpenTarget>).detail);
    });
    el.addEventListener('aifina:return-to-deal', (e) => {
      returns.push((e as CustomEvent<{ dealUuid: string; invoiceId?: string }>).detail);
    });
    el.dealUuid = DEAL_D;
    el.hostGateway = gateway;
    document.body.append(el);

    try {
      const root = el.shadowRoot!;
      const backBtn = root.querySelector('button[data-return="true"]') as HTMLButtonElement;
      const retryBtn = root.querySelector('button[data-retry="true"]') as HTMLButtonElement;

      for (const failureMode of [
        'drift_balance',
        'drift_revision',
        'drift_role',
        'drift_org',
        'drift_deal',
        'stale_snapshot',
      ] as const) {
        mode = failureMode;
        await el.refresh();
        expect(el.registerState).toBe('ready');
        await el.openInvoice(INV_B, '2');
        expect(el.registerState).toBe('version_conflict');
        expect(el.f1RowCount).toBe(0);
        expect(el.snapshot).toBe('');
        expect(el.selectedPreview).toBeUndefined();
        expect(root.querySelectorAll('li')).toHaveLength(0);
        expect(root.textContent).not.toContain('Счетов нет');
        expect(root.textContent).not.toContain('2\u00A0500,00');
        expect(retryBtn.hidden).toBe(false);
        expect(backBtn.hidden).toBe(false);
        expect(opened).toHaveLength(0);
        // After failure, calling openInvoice directly without re-admission does nothing.
        expect(await el.openInvoice(INV_B, '2')).toBeUndefined();
      }

      // 403 revocation wipes data/scope and exposes return action without tokens or sums.
      mode = 'revoked_403';
      await el.refresh();
      await el.openInvoice(INV_B, '2');
      expect(el.registerState).toBe('contact_admin');
      expect(el.f1RowCount).toBe(0);
      expect(el.snapshot).toBe('');
      expect(root.querySelectorAll('li')).toHaveLength(0);
      expect(backBtn.hidden).toBe(false);
      backBtn.click();
      expect(returns).toEqual([{ dealUuid: DEAL_D }]);

      // Recovery on new snapshot where B disappeared does NOT auto-substitute A.
      mode = 'recover_without_b';
      retryBtn.click();
      await vi.waitFor(() => expect(el.registerState).toBe('ready'));
      expect(el.snapshot).toBe(SNAP_2);
      expect(el.f1RowCount).toBe(1);
      expect(root.querySelector(`li[data-invoice-id="${INV_B}"]`)).toBeNull();
      expect(root.querySelector(`li[data-invoice-id="${INV_A}"]`)).not.toBeNull();
      expect(opened).toHaveLength(0);
      expect(writeCount).toBe(0);
    } finally {
      el.remove();
    }
  });
});
