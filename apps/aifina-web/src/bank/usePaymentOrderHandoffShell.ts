import { reactive } from 'vue';
import {
  createInitialHandoffState,
  createPaymentOrderHandoffController,
  httpPaymentOrderHandoffClient,
  type BankStatusPollPayload,
  type HandoffRouteState,
  type PaymentOrderHandoffClient,
  type PaymentOrderTab,
} from './paymentOrderHandoff';

export interface PaymentOrderHandoffShellContext {
  getClient: () => PaymentOrderHandoffClient;
  getOrgId: () => string;
  getRole: () => string;
  getPolicyEpoch: () => number;
  isAssistantActor: () => boolean;
  allowDraftHandoff: () => boolean;
  nowMs?: () => number;
}

/**
 * Reactive shell wrapper kept outside destroyed Vue panels so pending
 * `unknown_outcome`, `activeAttemptKey`, and draft notes survive resize/unmount.
 */
export function usePaymentOrderHandoffShell(ctx: PaymentOrderHandoffShellContext) {
  const state = reactive(createInitialHandoffState());
  const controller = createPaymentOrderHandoffController({
    getClient: () => ctx.getClient() ?? httpPaymentOrderHandoffClient,
    ...(ctx.nowMs ? { nowMs: ctx.nowMs } : {}),
    onChange: snap => {
      Object.assign(state, snap);
    },
  });

  function syncScope(): boolean {
    return controller.bindContext(
      ctx.getOrgId(),
      ctx.getRole(),
      ctx.getPolicyEpoch(),
    );
  }

  async function openSection(
    sectionName: string,
    opts: { route?: Partial<HandoffRouteState>; pushRoute?: boolean } = {},
  ): Promise<void> {
    syncScope();
    await controller.openSection(sectionName, opts.route, opts.pushRoute ?? false);
  }

  async function selectOrder(orderId: string, pushRoute = true): Promise<void> {
    syncScope();
    await controller.selectOrder(orderId, pushRoute);
  }

  function setTab(tab: PaymentOrderTab, pushRoute = false): void {
    controller.setTab(tab, pushRoute);
  }

  function setDraftNote(note: string): void {
    controller.setDraftNote(note);
  }

  function clearSelectionForNarrowBack(): string {
    return controller.clearSelectionForNarrowBack();
  }

  function requestAccess(): void {
    controller.requestAccess();
  }

  function canPushDraft(): boolean {
    // Touch reactive shell state so Vue re-evaluates :can-push on every async transition.
    void state.selectedOrder;
    void state.authDenied;
    void state.objectMissing;
    void state.busy;
    void state.pendingUnknownOutcome;
    return controller.canPushDraft({
      isAssistantActor: ctx.isAssistantActor(),
      allowDraftHandoff: ctx.allowDraftHandoff(),
    });
  }

  function canCancelHandoff(): boolean {
    void state.selectedOrder;
    void state.authDenied;
    void state.busy;
    void state.pendingUnknownOutcome;
    return controller.canCancelHandoff();
  }

  async function pushDraft(attemptKey: string, humanProofToken: string): Promise<boolean> {
    syncScope();
    return controller.pushDraft({
      attemptKey,
      humanProofToken,
      isAssistantActor: ctx.isAssistantActor(),
      allowDraftHandoff: ctx.allowDraftHandoff(),
    });
  }

  async function reconcileStatus(
    poll: BankStatusPollPayload,
    idempotencyKey?: string,
  ) {
    syncScope();
    return controller.reconcileStatus({
      poll,
      ...(idempotencyKey ? { idempotencyKey } : {}),
    });
  }

  async function cancelAttempt(reason: string): Promise<boolean> {
    syncScope();
    return controller.cancelAttempt(reason);
  }

  function reset(clearOrgState = false): void {
    controller.reset(clearOrgState);
  }

  return {
    state,
    controller,
    syncScope,
    openSection,
    selectOrder,
    setTab,
    setDraftNote,
    clearSelectionForNarrowBack,
    requestAccess,
    canPushDraft,
    canCancelHandoff,
    pushDraft,
    reconcileStatus,
    cancelAttempt,
    reset,
  };
}

export type PaymentOrderHandoffShell = ReturnType<typeof usePaymentOrderHandoffShell>;
