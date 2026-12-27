// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';
import { type SiblingInvoiceScreenV2 } from '../transport/apiClient';
import {
  F1HostGatewayError,
  validateF1FormPreview,
  validateF1GridWindowPage,
  validateF1InvoiceRow,
  type F1HostGateway,
} from '../transport/f1HostGateway';
import { DealInvoices } from './dealInvoices';

const DEAL_D = '01963a80-7c10-7000-8000-0000000000d1';
const ORG_A = 'org_01J00000000000000000000001';
const SNAP_1 = 'v1:7:0123456789abcdef01234567';
const SNAP_2 = 'v1:8:fedcba9876543210fedcba98';

function screenOk(role = 'accountant'): SiblingInvoiceScreenV2 {
  return {
    schema: 'aifina.ui/v2',
    catalogVersion: 'aifina.ui/v2',
    version: 'v1',
    orgId: ORG_A,
    role,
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
  };
}

function makeInvoice(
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
  const totalMinor = overrides.totalMinor ?? '100000';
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

function winPage(rows: unknown[], nextCursor: string | null = null, snapshot = SNAP_1, role = 'accountant') {
  return validateF1GridWindowPage(
    {
      data: { dealUuid: DEAL_D, orgId: ORG_A, role, snapshot, version: 'v1', rows },
      meta: { nextCursor },
    },
    { dealUuid: DEAL_D },
  );
}

describe('C19b F1 register state discrimination and exact 52-row reconciliation (Z261, Z262, Z263)', () => {
  it('Z261: distinguishes contact_admin (403, zero sums) from indistinguishable anti-oracle 404 and requires reload on restore', async () => {
    let mode: 'owner_403' | 'hidden_404' | 'missing_404' | 'accountant_ok' = 'owner_403';
    const invA = makeInvoice(183, {
      invoiceId: 'doc_01J00000000000000000000183',
      number: '183',
      date: '2026-12-15',
      totalMinor: '1000000',
      paidMinor: '700000',
      status: 'PARTIAL',
    });

    const gateway: F1HostGateway = {
      async getInvoiceScreen() {
        if (mode === 'owner_403') {
          throw new F1HostGatewayError('denied', 403, 'aifina.authz.denied');
        }
        return screenOk('accountant');
      },
      async listInvoices() {
        throw new Error('unused');
      },
      async getInvoice() {
        throw new Error('unused');
      },
      async gridWindow() {
        if (mode === 'hidden_404' || mode === 'missing_404') {
          throw new F1HostGatewayError('deal or document unavailable', 404, 'aifina.resource.not_found');
        }
        return winPage([invA]);
      },
      async formPreview() {
        throw new F1HostGatewayError('deal or document unavailable', 404, 'aifina.resource.not_found');
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    el.dealUuid = DEAL_D;
    el.hostGateway = gateway;
    document.body.append(el);
    try {
      const root = el.shadowRoot!;
      await vi.waitFor(() => expect(el.registerState).toBe('contact_admin'));
      expect(root.textContent).toContain('Обратитесь к администратору');
      expect(root.textContent).not.toContain('Счетов нет');
      expect(root.textContent).not.toContain('1000000');
      expect(root.textContent).not.toContain('300000');
      // Create button completely removed from F1 shadow DOM.
      expect(root.textContent).not.toContain('Выставить счёт');

      // Foreign vs missing deal 404 messages are byte-for-byte identical (anti-oracle).
      mode = 'hidden_404';
      await el.refresh();
      expect(el.registerState).toBe('not_found');
      const hiddenMsg = root.querySelector('output')!.textContent;

      mode = 'missing_404';
      await el.refresh();
      expect(el.registerState).toBe('not_found');
      expect(root.querySelector('output')!.textContent).toBe(hiddenMsg);

      // Restoring permission requires a new explicit request.
      mode = 'accountant_ok';
      await el.refresh();
      expect(el.registerState).toBe('ready');
      expect(el.f1RowCount).toBe(1);
      expect(root.textContent).toContain('№183');
      expect(root.textContent).toContain('3\u00A0000,00 RUB');

      // Direct preview of hidden invoice returns identical anti-oracle 404 and clears stale display.
      await el.openInvoice('doc_01J00000000000000000000184');
      expect(el.registerState).toBe('not_found');
      expect(root.querySelector('output')!.textContent).toBe(hiddenMsg);
      expect(root.querySelector('li')).toBeNull();
    } finally {
      el.remove();
    }
  });

  it('Z262: rejects tampered balance arithmetic and selects exact invoiceId across 52 unique rows including duplicate numbers', async () => {
    expect(() =>
      validateF1InvoiceRow(
        makeInvoice(184, {
          totalMinor: '250000',
          paidMinor: '0',
          balanceMinor: '249999',
        }),
      ),
    ).toThrow('Invoice balance mismatch');

    const rows52 = Array.from({ length: 52 }, (_, i) => {
      const idx = i + 1;
      if (idx === 1) {
        return makeInvoice(1, {
          invoiceId: 'doc_01J00000000000000000000183',
          number: '183',
          date: '2026-12-15',
          status: 'PARTIAL',
          totalMinor: '1000000',
          paidMinor: '700000',
        });
      }
      if (idx === 2) {
        return makeInvoice(2, {
          invoiceId: 'doc_01J00000000000000000000184',
          number: '184',
          date: '2026-12-16',
          status: 'POSTED',
          totalMinor: '250000',
          paidMinor: '0',
        });
      }
      if (idx === 52) {
        // Row beyond the 50-row page boundary sharing the same document number '184' with a distinct invoiceId.
        return makeInvoice(52, {
          invoiceId: 'doc_01J00000000000000000099184',
          number: '184',
          date: '2026-12-17',
          status: 'POSTED',
          totalMinor: '500000',
          paidMinor: '100000',
        });
      }
      return makeInvoice(idx, { number: `N-${idx}`, totalMinor: '10000', paidMinor: '0' });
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
        if (!input.cursor) {
          return winPage(rows52.slice(0, 50), 'cur_page_2');
        }
        expect(input.cursor).toBe('cur_page_2');
        return winPage(rows52.slice(50, 52), null);
      },
      async formPreview(input) {
        const match = rows52.find((r) => r.invoiceId === input.invoiceId)!;
        return validateF1FormPreview(
          {
            data: {
              dealUuid: DEAL_D,
              orgId: ORG_A,
              role: 'accountant',
              snapshot: SNAP_1,
              ...match,
              allowedActions: ['view', 'open', 'pdf'],
            },
            meta: { nextCursor: null },
          },
          { dealUuid: DEAL_D, invoiceId: input.invoiceId },
        );
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    el.dealUuid = DEAL_D;
    el.hostGateway = gateway;
    document.body.append(el);
    try {
      const root = el.shadowRoot!;
      await vi.waitFor(() => expect(el.registerState).toBe('ready'));
      expect(el.f1RowCount).toBe(52);
      const uniqueIds = new Set(el.f1Rows.map((r) => r.invoiceId));
      expect(uniqueIds.size).toBe(52);

      const liA = root.querySelector('li[data-invoice-id="doc_01J00000000000000000000183"]')!;
      const liB = root.querySelector('li[data-invoice-id="doc_01J00000000000000000000184"]')!;
      const li52 = root.querySelector('li[data-invoice-id="doc_01J00000000000000000099184"]')!;
      expect(liA.getAttribute('data-balance-minor')).toBe('300000');
      expect(liA.getAttribute('data-paid-minor')).toBe('700000');
      expect(liB.getAttribute('data-balance-minor')).toBe('250000');
      expect(liB.getAttribute('data-date')).toBe('2026-12-16');
      expect(liB.getAttribute('data-number')).toBe('184');
      expect(li52.getAttribute('data-balance-minor')).toBe('400000');

      // Open invoice B strictly by invoiceId (not confused with row 52 having the same number '184').
      liB.querySelector('button')!.click();
      await vi.waitFor(() => expect(el.selectedPreview?.invoiceId).toBe('doc_01J00000000000000000000184'));
      expect(el.selectedPreview?.balance?.minor).toBe('250000');
      expect(el.selectedPreview?.date).toBe('2026-12-16');
    } finally {
      el.remove();
    }
  });

  it('Z263: distinguishes confirmed empty, unlinked setup_required, incomplete page 2, repeated cursor, and mutated duplicate row', async () => {
    let scenario:
      | 'empty'
      | 'unlinked'
      | 'page2_fail'
      | 'repeated_cursor'
      | 'mutated_duplicate'
      | 'snapshot_drift'
      | 'full_52' = 'empty';
    const rows52 = Array.from({ length: 52 }, (_, i) => makeInvoice(i + 1));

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
        if (scenario === 'empty') {
          return winPage([], null);
        }
        if (scenario === 'unlinked') {
          throw new F1HostGatewayError(
            'deal link is not configured',
            404,
            'aifina.sibling.deal_link_missing',
          );
        }
        if (scenario === 'page2_fail') {
          if (!input.cursor) return winPage(rows52.slice(0, 50), 'cur_2');
          throw new Error('network reset');
        }
        if (scenario === 'repeated_cursor') {
          return winPage(rows52.slice(0, 1), 'loop_cursor');
        }
        if (scenario === 'mutated_duplicate') {
          if (!input.cursor) return winPage([makeInvoice(1, { totalMinor: '100000' })], 'cur_2');
          return winPage([makeInvoice(1, { totalMinor: '100001' })], null);
        }
        if (scenario === 'snapshot_drift') {
          if (!input.cursor) return winPage(rows52.slice(0, 50), 'cur_2', SNAP_1);
          return winPage(rows52.slice(50, 52), null, SNAP_2);
        }
        if (!input.cursor) return winPage(rows52.slice(0, 50), 'cur_2', SNAP_2);
        return winPage(rows52.slice(50, 52), null, SNAP_2);
      },
      async formPreview() {
        throw new Error('unused');
      },
    };

    const el = document.createElement('aifina-deal-invoices') as DealInvoices;
    expect(el).toBeInstanceOf(DealInvoices);
    el.dealUuid = DEAL_D;
    el.hostGateway = gateway;
    document.body.append(el);
    try {
      const root = el.shadowRoot!;
      const notice = () => root.querySelector('output')!.textContent ?? '';

      // 1. Confirmed empty ONLY says 'Счетов нет'.
      await vi.waitFor(() => expect(el.registerState).toBe('empty_confirmed'));
      expect(notice()).toBe('Счетов нет');

      // 2. Unlinked deal -> setup_required, NOT 'Счетов нет'.
      scenario = 'unlinked';
      await el.refresh();
      expect(el.registerState).toBe('setup_required');
      expect(notice()).toContain('Связь сделки не настроена');
      expect(notice()).not.toContain('Счетов нет');

      // 3. Page 2 network failure -> incomplete, partial rows discarded, NOT 'Счетов нет'.
      scenario = 'page2_fail';
      await el.refresh();
      expect(el.registerState).toBe('incomplete');
      expect(el.f1RowCount).toBe(0);
      expect(root.querySelectorAll('li')).toHaveLength(0);
      expect(notice()).toContain('неполный');
      expect(notice()).not.toContain('Счетов нет');

      // 4. Repeated cursor -> stopped immediately.
      scenario = 'repeated_cursor';
      await el.refresh();
      expect(el.registerState).toBe('repeated_cursor');
      expect(el.f1RowCount).toBe(0);
      expect(notice()).toContain('Повтор курсора');
      expect(notice()).not.toContain('Счетов нет');

      // 5. Same invoiceId with mutated amount (even same revision) -> version_conflict.
      scenario = 'mutated_duplicate';
      await el.refresh();
      expect(el.registerState).toBe('version_conflict');
      expect(el.f1RowCount).toBe(0);
      expect(notice()).not.toContain('Счетов нет');

      // 6. Snapshot change across pages -> version_conflict.
      scenario = 'snapshot_drift';
      await el.refresh();
      expect(el.registerState).toBe('version_conflict');
      expect(el.f1RowCount).toBe(0);

      // 7. Clean new snapshot -> all 52 unique keys exactly once.
      scenario = 'full_52';
      await el.refresh();
      expect(el.registerState).toBe('ready');
      expect(el.f1RowCount).toBe(52);
      expect(new Set(el.f1Rows.map((r) => r.invoiceId)).size).toBe(52);
      expect(root.querySelectorAll('li')).toHaveLength(52);
    } finally {
      el.remove();
    }
  });
});
