// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { parseMoneyDto } from '../transport/apiClient';
import {
  DealInvoices,
  clearPersistedF3DraftStatesForTests,
  type F3DraftBasisDescriptor,
  type F3DraftGateway,
  type F3DraftServerOutcome,
} from './dealInvoices';

const ORG_A = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const DEAL_D = '01963a80-7c10-7000-8000-0000000000da';
const DOC_D = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const RCP_Q4 = 'rcp_01J9Z8K4M2N6P8Q0R2S4T6V8W2';
const ATTEMPT_O4 = '01963a80-7c10-7000-8000-0000000000d4';

function makeBasis(overrides?: Partial<F3DraftBasisDescriptor>): F3DraftBasisDescriptor {
  return {
    orgId: ORG_A,
    dealUuid: DEAL_D,
    sourceKind: 'commerce.invoice',
    sourceId: 'X',
    settlementPartId: 'P3',
    revision: 4,
    totalGross: parseMoneyDto({ minor: '34050', currency: 'RUB' }),
    leaderMode: 'manual_command',
    f3WriteAdmitted: true,
    f3DeliveryEnabled: true,
    policyEpoch: 7,
    rightsVersion: 7,
    ...overrides,
  };
}

function committedOutcome(overrides?: Partial<F3DraftServerOutcome>): F3DraftServerOutcome {
  return {
    outcome: 'committed',
    attemptId: ATTEMPT_O4,
    orgId: ORG_A,
    dealId: DEAL_D,
    invoiceId: DOC_D,
    cmdReceiptId: RCP_Q4,
    targetDocState: 'DRAFT',
    documentVersion: 1,
    digestVerified: true,
    receiptSchemaVersion: '2.0',
    workerCurrent: true,
    staleFenceToken: false,
    policyEpoch: 7,
    postedConfirmed: false,
    retryAllowed: false,
    seatAcquired: false,
    rightsVersion: 7,
    ...overrides,
  };
}

function makeElement(basis: F3DraftBasisDescriptor, gateway: F3DraftGateway): DealInvoices {
  const el = document.createElement('aifina-deal-invoices') as DealInvoices;
  el.dealUuid = DEAL_D;
  el.f3DraftGateway = gateway;
  el.f3DraftBasis = basis;
  document.body.append(el);
  return el;
}

describe('F3 separate draft confirmation and result view', () => {
  beforeEach(() => {
    clearPersistedF3DraftStatesForTests();
  });

  afterEach(() => {
    clearPersistedF3DraftStatesForTests();
    document.body.replaceChildren();
    vi.restoreAllMocks();
  });

  it('shows basis/revision/amount, exposes create only in admitted manual mode, and locks event/unknown modes', () => {
    const gateway: F3DraftGateway = {
      createDraft: vi.fn(async () => committedOutcome()),
      reconcileAttempt: vi.fn(async () => committedOutcome()),
    };

    const manual = makeElement(makeBasis(), gateway);
    const panel = manual.shadowRoot!.querySelector<HTMLElement>('[data-f3-draft-panel]')!;
    expect(panel.hidden).toBe(false);
    expect(panel.dataset.draftBasis).toBe('commerce.invoice:X:P3');
    expect(panel.dataset.draftRevision).toBe('4');
    expect(panel.dataset.draftAmount).toBe('34050');
    expect(manual.shadowRoot!.querySelector<HTMLButtonElement>('[data-create-draft]')!.hidden).toBe(false);
    expect(manual.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.hidden).toBe(true);
    manual.remove();

    // Event mode without delegation -> reconcile first, create hidden, zero writes.
    const eventEl = makeElement(
      makeBasis({ leaderMode: 'event', delegationApproved: false }),
      gateway,
    );
    expect(eventEl.shadowRoot!.querySelector<HTMLButtonElement>('[data-create-draft]')!.hidden).toBe(true);
    expect(eventEl.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.hidden).toBe(false);
    expect(eventEl.shadowRoot!.textContent).toContain('без делегации');
    eventEl.remove();

    // Unknown mode -> creation completely closed.
    const unknownEl = makeElement(makeBasis({ leaderMode: 'unknown' }), gateway);
    expect(unknownEl.shadowRoot!.querySelector<HTMLButtonElement>('[data-create-draft]')!.hidden).toBe(true);
    expect(unknownEl.shadowRoot!.textContent).toContain('запись закрыта');
    unknownEl.remove();

    expect(gateway.createDraft).not.toHaveBeenCalled();
  });

  it('local reset and remount never unlock second create; verifies q4/h4, opens draft and returns focus by keyboard', async () => {
    const reconcileQueue: F3DraftServerOutcome[] = [
      committedOutcome({ staleFenceToken: true, workerCurrent: false }),
      committedOutcome({ digestVerified: false }),
      committedOutcome({ targetDocState: 'POSTED' }),
      committedOutcome({ postedConfirmed: true }),
    ];
    const gateway: F3DraftGateway = {
      createDraft: vi.fn(async () => {
        throw new Error('network lost after commit');
      }),
      reconcileAttempt: vi.fn(async () => reconcileQueue.shift()!),
    };

    const el = makeElement(makeBasis(), gateway);
    const createBtn = el.shadowRoot!.querySelector<HTMLButtonElement>('[data-create-draft]')!;
    createBtn.click();
    await vi.waitFor(() => expect(el.f3DraftState).toBe('unknown'));
    expect(gateway.createDraft).toHaveBeenCalledTimes(1);

    // Local reset & full disconnect/remount (simulating tab reload) MUST NOT unlock a second create.
    el.setAttribute('deal-uuid', DEAL_D);
    el.remove();
    const reloaded = makeElement(makeBasis(), gateway);
    expect(reloaded.f3CreateAttempted).toBe(true);
    expect(reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-create-draft]')!.hidden).toBe(true);
    expect(await reloaded.createDraftF3()).toBe(false);
    expect(gateway.createDraft).toHaveBeenCalledTimes(1);

    // Stale worker rejected.
    reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.click();
    await vi.waitFor(() => expect(reloaded.shadowRoot!.textContent).toContain('устаревшего обработчика'));
    expect(reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-open-draft]')!.hidden).toBe(true);

    // Bad h4 digest rejected.
    reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.click();
    await vi.waitFor(() => expect(reloaded.f3DraftState).toBe('conflict'));
    expect(reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-open-draft]')!.hidden).toBe(true);

    // POSTED state rejected.
    reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.click();
    await vi.waitFor(() => expect(reloaded.f3DraftState).toBe('conflict'));

    // Valid q4/d/h4 committed receipt -> "Черновик сохранён" (never "Проведено") + "Открыть".
    reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.click();
    await vi.waitFor(() => expect(reloaded.f3DraftState).toBe('committed'));
    expect(reloaded.shadowRoot!.querySelector('[data-draft-status]')!.textContent).toBe('Черновик сохранён');
    expect(reloaded.shadowRoot!.textContent).not.toContain('Проведено');

    const openedEvents: CustomEvent<Record<string, unknown>>[] = [];
    const returnedEvents: CustomEvent<Record<string, unknown>>[] = [];
    reloaded.addEventListener('aifina:open-verified-draft', (e) => openedEvents.push(e as CustomEvent<Record<string, unknown>>));
    reloaded.addEventListener('aifina:return-to-deal', (e) => returnedEvents.push(e as CustomEvent<Record<string, unknown>>));

    const openBtn = reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-open-draft]')!;
    expect(openBtn.hidden).toBe(false);
    openBtn.click();
    expect(openedEvents).toHaveLength(1);
    expect(openedEvents[0]!.detail).toMatchObject({
      dealUuid: DEAL_D,
      invoiceId: DOC_D,
      cmdReceiptId: RCP_Q4,
      documentVersion: 1,
      stage: 'draft_saved',
      targetDocState: 'DRAFT',
      postedConfirmed: false,
      retryAllowed: false,
      commandsSent: 0,
    });

    const backBtn = reloaded.shadowRoot!.querySelector<HTMLButtonElement>('[data-draft-back]')!;
    expect(reloaded.shadowRoot!.activeElement).toBe(backBtn);
    reloaded.shadowRoot!.querySelector<HTMLElement>('[data-f3-draft-panel]')!.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }),
    );
    expect(reloaded.shadowRoot!.activeElement).toBe(openBtn);
    expect(returnedEvents).toHaveLength(1);
    expect(gateway.createDraft).toHaveBeenCalledTimes(1);
  });

  it('pauses creation when F3 is disabled, still reconciles committed q4, and hides stale policyEpoch details', async () => {
    const gateway: F3DraftGateway = {
      createDraft: vi.fn(async () => committedOutcome()),
      reconcileAttempt: vi.fn(async () => committedOutcome({ policyEpoch: 9, rightsVersion: 9 })),
    };

    const paused = makeElement(makeBasis({ f3DeliveryEnabled: false }), gateway);
    expect(paused.shadowRoot!.querySelector<HTMLButtonElement>('[data-create-draft]')!.hidden).toBe(true);
    expect(await paused.createDraftF3()).toBe(false);
    expect(gateway.createDraft).not.toHaveBeenCalled();

    // After policyEpoch bump from 7 to 9, fresh reconcile restores committed q4 without repeat create.
    paused.f3DraftBasis = makeBasis({ f3DeliveryEnabled: false, policyEpoch: 9 });
    paused.shadowRoot!.querySelector<HTMLButtonElement>('[data-reconcile-draft]')!.click();
    await vi.waitFor(() => expect(paused.f3DraftState).toBe('committed'));
    expect(paused.shadowRoot!.querySelector('[data-draft-status]')!.textContent).toBe('Черновик сохранён');
    expect(gateway.createDraft).not.toHaveBeenCalled();

    // Bumping policyEpoch again hides old details until a fresh read confirms them.
    paused.f3DraftBasis = makeBasis({ f3DeliveryEnabled: false, policyEpoch: 10 });
    expect(paused.f3DraftState).toBe('unknown');
    expect(paused.shadowRoot!.querySelector<HTMLButtonElement>('[data-open-draft]')!.hidden).toBe(true);
  });
});
