import {
  AifinaApiClient,
  F1_CONTRACT_VERSION,
  F1_MAX_PAGE_LIMIT,
  F1_UI_SCHEMA_VERSION,
  createF1InvoiceOpenTarget,
  formatMoneyDto,
  parseMoneyDto,
  type F1InvoiceOpenTarget,
  type MoneyDto,
  type SiblingInvoiceScreenV2,
} from '../transport/apiClient';
import {
  reconcileF1ReadContext,
  type F1HostGateway,
  type F1InvoiceFormPreview,
  type F1InvoiceGridWindowPage,
  type F1InvoiceRow,
} from '../transport/f1HostGateway';

export type F1RegisterState =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'empty_confirmed'
  | 'setup_required'
  | 'contact_admin'
  | 'not_found'
  | 'incomplete'
  | 'repeated_cursor'
  | 'version_conflict'
  | 'error';

const LINK_MISSING_CODE = 'aifina.sibling.deal_link_missing';
const SNAPSHOT_STALE_CODE = 'aifina.conflict.snapshot_stale';
const SCOPE_MISMATCH_CODE = 'aifina.f1.scope_mismatch';
const UUIDV7_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const INVOICE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

function previewMatchesRow(preview: F1InvoiceFormPreview, row: F1InvoiceRow): boolean {
  if (preview.revision !== row.revision || preview.version !== row.version) return false;
  if (preview.number !== undefined && preview.number !== row.number) return false;
  if (preview.date !== undefined && preview.date !== row.date) return false;
  if (preview.status !== undefined && preview.status !== row.status) return false;
  if (preview.currency !== undefined && preview.currency !== row.currency) return false;
  if (
    preview.totalGross !== undefined &&
    (preview.totalGross.minor !== row.totalGross.minor ||
      preview.totalGross.currency !== row.totalGross.currency)
  ) {
    return false;
  }
  if (
    preview.paid !== undefined &&
    (preview.paid.minor !== row.paid.minor || preview.paid.currency !== row.paid.currency)
  ) {
    return false;
  }
  if (
    preview.balance !== undefined &&
    (preview.balance.minor !== row.balance.minor ||
      preview.balance.currency !== row.balance.currency)
  ) {
    return false;
  }
  return true;
}

function rowFingerprint(r: F1InvoiceRow): string {
  return [
    r.revision,
    r.version,
    r.number,
    r.date,
    r.status,
    r.currency,
    r.totalGross.minor,
    r.paid.minor,
    r.balance.minor,
  ].join('|');
}

function classifyF1Error(
  error: unknown,
  pageIndex: number,
): { state: F1RegisterState; message: string } {
  const err = error as { status?: unknown; code?: unknown; message?: unknown } | null;
  const status = typeof err?.status === 'number' ? err.status : 0;
  const code = typeof err?.code === 'string' ? err.code : '';
  const fallback = error instanceof Error ? error.message : String(error);

  if (code === LINK_MISSING_CODE) {
    return {
      state: 'setup_required',
      message: 'Связь сделки не настроена. Настройте однозначную привязку сделки.',
    };
  }
  if (status === 403) {
    return {
      state: 'contact_admin',
      message: 'Недостаточно прав для просмотра счетов. Обратитесь к администратору организации.',
    };
  }
  if (status === 404) {
    return {
      state: 'not_found',
      message: 'Сделка или документ недоступны.',
    };
  }
  if (status === 409 || code === SNAPSHOT_STALE_CODE || code === SCOPE_MISMATCH_CODE) {
    return {
      state: 'version_conflict',
      message: 'Конфликт версий строки или снимка. Повторите загрузку с начала.',
    };
  }
  if (code === 'aifina.f1.repeated_cursor') {
    return {
      state: 'repeated_cursor',
      message: 'Повтор курсора списка счетов. Повторите загрузку с начала.',
    };
  }
  if (pageIndex > 0) {
    return {
      state: 'incomplete',
      message: 'Список счетов неполный: не удалось загрузить следующую страницу. Повторите загрузку.',
    };
  }
  return { state: 'error', message: fallback };
}

type FormFields = Readonly<Record<string, unknown>>;
type Invoice = {invoiceId: string; number: string; kind: string; status: string;
  totalGross: MoneyDto; vat: MoneyDto; paid: MoneyDto; balance?: MoneyDto; date?: string; revision?: string;
  vaulterRef: string | null; sbpQrPayload?: string | null};
type Register = {data: {dealUuid: string; orgId: string; invoices: Invoice[]}; meta: {nextCursor: string | null}};
const issued = new Set(['POSTED', 'PAID', 'PARTIAL']);
const route = '/app/accounting/invoices';
function button(label: string, action: () => void) {
  const el = document.createElement('button');
  el.textContent = label;
  el.onclick = action;
  return el;
}

export type F3LeaderMode = 'manual_command' | 'event' | 'unknown';

export type F3DraftStage =
  | 'idle'
  | 'checking'
  | 'pending'
  | 'unknown'
  | 'committed'
  | 'conflict'
  | 'forbidden'
  | 'paused_f3_disabled'
  | 'unavailable';

export interface F3DraftBasisDescriptor {
  readonly orgId: string;
  readonly dealUuid: string;
  readonly sourceKind: string;
  readonly sourceId: string;
  readonly settlementPartId: string;
  readonly revision: number;
  readonly totalGross: MoneyDto;
  readonly leaderMode: F3LeaderMode;
  readonly f3WriteAdmitted: boolean;
  readonly f3DeliveryEnabled: boolean;
  readonly delegationApproved?: boolean;
  readonly policyEpoch: number;
  readonly rightsVersion?: string | number;
  readonly backRoute?: string;
}

export interface F3DraftServerOutcome {
  readonly outcome: 'committed' | 'pending' | 'unknown' | 'conflict' | 'forbidden' | 'stale_epoch' | 'unavailable';
  readonly attemptId?: string | null;
  readonly orgId?: string | null;
  readonly dealId?: string | null;
  readonly invoiceId?: string | null;
  readonly cmdReceiptId?: string | null;
  readonly targetDocState?: string | null;
  readonly documentVersion?: number | null;
  readonly digestVerified?: boolean;
  readonly receiptSchemaVersion?: string | null;
  readonly workerCurrent?: boolean;
  readonly staleFenceToken?: boolean;
  readonly policyEpoch?: number | null;
  readonly postedConfirmed?: boolean;
  readonly retryAllowed?: boolean;
  readonly seatAcquired?: boolean;
  readonly rightsVersion?: string | number | null;
  readonly message?: string | null;
}

export interface F3DraftGateway {
  createDraft(
    input: {
      readonly orgId: string;
      readonly dealUuid: string;
      readonly sourceKind: string;
      readonly sourceId: string;
      readonly settlementPartId: string;
      readonly revision: number;
      readonly totalGross: MoneyDto;
      readonly policyEpoch: number;
    },
    signal: AbortSignal,
  ): Promise<F3DraftServerOutcome>;
  reconcileAttempt(
    input: {
      readonly orgId: string;
      readonly dealUuid: string;
      readonly sourceKind: string;
      readonly sourceId: string;
      readonly settlementPartId: string;
      readonly revision: number;
      readonly policyEpoch: number;
    },
    signal: AbortSignal,
  ): Promise<F3DraftServerOutcome>;
}

export interface F3PersistedAttemptState {
  readonly stage: F3DraftStage;
  readonly message: string;
  readonly attemptId: string | null;
  readonly invoiceId: string | null;
  readonly cmdReceiptId: string | null;
  readonly documentVersion: number | null;
  readonly createAttempted: boolean;
  readonly policyEpoch: number;
  readonly rightsVersion: string | number | null;
  readonly orgId: string;
  readonly dealUuid: string;
}

// Persisted OUTSIDE the DealInvoices element instance so local reset(), disconnect, or reload
// re-entry NEVER unlocks a second create command for an already-accepted/unknown/committed basis.
const persistedF3AttemptStates = new Map<string, F3PersistedAttemptState>();

export function clearPersistedF3DraftStatesForTests(): void {
  persistedF3AttemptStates.clear();
}

function f3BasisStorageKey(basis: F3DraftBasisDescriptor): string {
  return JSON.stringify([
    basis.orgId,
    basis.dealUuid,
    basis.sourceKind,
    basis.sourceId,
    basis.settlementPartId,
    basis.revision,
  ]);
}

const F3_DOC_ID_RE = /^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$|^[A-Za-z0-9_-]{1,128}$/;
const F3_RECEIPT_ID_RE = /^(rcp|cmd)_[0-9A-HJKMNP-TV-Z]{26}$|^[A-Za-z0-9_-]{1,128}$/;

export class DealInvoices extends HTMLElement {
  static observedAttributes = ['deal-uuid', 'seam-base-path', 'profile'];
  readonly #root = this.attachShadow({mode: 'open'});
  readonly #list = document.createElement('ul');
  readonly #notice = document.createElement('output');
  readonly #create = button('Выставить счёт', () => void this.issue());
  readonly #ledger = button('В бухгалтерию', () => this.navigate(route));
  readonly #openForm = button('Открыть форму', () => this.requestOpenReadForm());
  readonly #retry = button('Повторить', () => void this.refresh());
  readonly #back = button('Вернуться к сделке', () => this.requestReturn());
  readonly #preview = document.createElement('section');
  readonly #draftPanel = document.createElement('section');
  readonly #draftSummary = document.createElement('p');
  readonly #draftStatus = document.createElement('output');
  readonly #createDraft = button('Создать черновик счёта', () => void this.createDraftF3());
  readonly #reconcileDraft = button('Уточнить результат', () => void this.reconcileDraftF3());
  readonly #openDraft = button('Открыть', () => this.openVerifiedDraftF3());
  readonly #draftBack = button('Назад к сделке', () => this.closeVerifiedDraftF3());
  readonly #draftDetail = document.createElement('div');
  #f3Basis: F3DraftBasisDescriptor | undefined;
  #f3Gateway: F3DraftGateway | undefined;
  #f3Stage: F3DraftStage = 'idle';
  #f3AttemptId: string | null = null;
  #f3InvoiceId: string | null = null;
  #f3ReceiptId: string | null = null;
  #f3DocVersion: number | null = null;
  #f3CreateAttempted = false;
  #f3RightsVersion: string | number | null = null;
  #f3DraftViewOpen = false;
  #f3Busy = false;
  #f3Seq = 0;
  #f3Abort: AbortController | undefined;
  #provider: (() => Promise<string>) | undefined;
  #hostGateway: F1HostGateway | undefined;
  #abort: AbortController | undefined;
  #screen: SiblingInvoiceScreenV2 | undefined;
  #lastWindow: F1InvoiceGridWindowPage | undefined;
  #snapshot = '';
  #role = '';
  #selectedPreview: F1InvoiceFormPreview | undefined;
  #lastFocusedInvoiceId = '';
  #previewingInvoiceId = '';
  #generation = 0;
  #read = 0;
  #org = '';
  #admitted = false;
  #busy = false;
  #loading = false;
  #registerState: F1RegisterState = 'idle';
  #rows = new Map<string, Invoice>();
  #f1Rows = new Map<string, F1InvoiceRow>();
  #pending: {fields: FormFields; key: string} | undefined;
  #created = new Set<string>();
  /** The host opens the Rust-managed document form and returns its confirmed fields. */
  confirmInvoice?: (dealUuid: string) => Promise<FormFields | null>;
  get hostGateway() { return this.#hostGateway; }
  set hostGateway(gw: F1HostGateway | undefined) {
    this.#hostGateway = gw;
    this.reset();
  }
  get getSiblingToken() { return this.#provider; }
  set getSiblingToken(fn: (() => Promise<string>) | undefined) {
    this.#provider = fn;
    this.reset();
  }
  get isLoading() { return this.#loading; }
  get registerState() { return this.#registerState; }
  get f1RowCount() { return this.#f1Rows.size; }
  get f1Rows(): readonly F1InvoiceRow[] { return Array.from(this.#f1Rows.values()); }
  get snapshot() { return this.#snapshot; }
  get selectedPreview() { return this.#selectedPreview; }
  get profile(): string { return (this.getAttribute('profile') ?? '').toLowerCase(); }
  set profile(value: string) {
    if (!value) this.removeAttribute('profile');
    else this.setAttribute('profile', value);
  }
  get isReadOnlyNavigationMode(): boolean {
    return Boolean(this.#hostGateway) || this.profile === 'f1' || this.profile === 'f2';
  }
  get f3DraftBasis(): F3DraftBasisDescriptor | undefined { return this.#f3Basis; }
  set f3DraftBasis(value: F3DraftBasisDescriptor | undefined) {
    this.#f3Basis = value
      ? Object.freeze({
          ...value,
          totalGross: parseMoneyDto(value.totalGross),
        })
      : undefined;
    this.syncF3DraftFromPersistence();
  }
  get f3DraftGateway(): F3DraftGateway | undefined { return this.#f3Gateway; }
  set f3DraftGateway(value: F3DraftGateway | undefined) {
    this.#f3Gateway = value;
    this.syncF3DraftFromPersistence();
  }
  get f3DraftState(): F3DraftStage { return this.#f3Stage; }
  get f3CreateAttempted(): boolean { return this.#f3CreateAttempted; }
  get dealUuid() { return this.getAttribute('deal-uuid') ?? ''; }
  set dealUuid(id: string) { this.setAttribute('deal-uuid', id); }
  get currencyCode() { return this.getAttribute('currency-code') ?? 'RUB'; }
  set currencyCode(value: string) { this.setAttribute('currency-code', parseMoneyDto({minor:'0',currency:value}).currency); }
  get dealAmountMinor() { return BigInt(parseMoneyDto({minor:this.getAttribute('deal-amount-minor') ?? '0',currency:this.currencyCode}).minor); }
  set dealAmountMinor(value: bigint) { this.setAttribute('deal-amount-minor', parseMoneyDto({minor:value.toString(),currency:this.currencyCode}).minor); }
  get uePegCurrency() { return this.getAttribute('ue-peg-currency'); }
  set uePegCurrency(value: string | null) {
    if (value === null) this.removeAttribute('ue-peg-currency');
    else this.setAttribute('ue-peg-currency', parseMoneyDto({minor:'0',currency:value}).currency);
  }

  constructor() {
    super();
    const style = new CSSStyleSheet();
    style.replaceSync(':host{display:block;color:var(--ax-text,currentColor);font:inherit}ul{padding-inline-start:1.3em}li{margin-block:.5em}button,a{color:var(--ax-accent,LinkText);margin-inline-end:.65em}output{display:block}');
    this.#root.adoptedStyleSheets = [style];
    this.#notice.setAttribute('aria-live','polite');
    this.#retry.hidden = true;
    this.#retry.dataset.retry = 'true';
    this.#openForm.hidden = true;
    this.#openForm.dataset.openForm = 'true';
    this.#back.hidden = true;
    this.#back.dataset.return = 'true';
    this.#preview.dataset.preview = 'true';
    this.#preview.hidden = true;
    this.#draftPanel.dataset.f3DraftPanel = 'true';
    this.#draftPanel.hidden = true;
    this.#draftSummary.dataset.draftSummary = 'true';
    this.#draftStatus.dataset.draftStatus = 'true';
    this.#draftStatus.setAttribute('aria-live', 'polite');
    this.#createDraft.dataset.createDraft = 'true';
    this.#reconcileDraft.dataset.reconcileDraft = 'true';
    this.#openDraft.dataset.openDraft = 'true';
    this.#draftBack.dataset.draftBack = 'true';
    this.#draftDetail.dataset.draftDetail = 'true';
    this.#draftDetail.hidden = true;
    this.#draftPanel.addEventListener('keydown', (event) => {
      if (event.key === 'Escape' && this.#f3DraftViewOpen) {
        event.preventDefault();
        this.closeVerifiedDraftF3();
      }
    });
    this.#draftPanel.append(
      this.#draftSummary,
      this.#createDraft,
      this.#reconcileDraft,
      this.#openDraft,
      this.#draftDetail,
      this.#draftBack,
      this.#draftStatus,
    );
    this.#root.append(this.#list, this.#preview, this.#create, this.#ledger, this.#retry, this.#back, this.#notice);
  }
  connectedCallback() { this.reset(); }
  disconnectedCallback() { this.reset(false); }
  attributeChangedCallback() { this.reset(); }
  private cancelInFlight() {
    this.#abort?.abort();
    this.#abort = undefined;
    this.#loading = false;
    this.removeAttribute('aria-busy');
  }
  private reset(load = true) {
    ++this.#generation;
    this.cancelInFlight();
    if (load) {
      this.#org = '';
      this.#role = '';
      this.#snapshot = '';
      this.#screen = undefined;
      this.#lastWindow = undefined;
    }
    this.#selectedPreview = undefined;
    this.#lastFocusedInvoiceId = '';
    this.#previewingInvoiceId = '';
    this.#preview.replaceChildren();
    this.#preview.hidden = true;
    this.#admitted = false; this.#busy = false; this.#pending = undefined;
    this.#created.clear(); this.#rows.clear(); this.#f1Rows.clear();
    this.#list.replaceChildren(); this.#setNotice('idle', '');
    this.#retry.hidden = true;
    this.#back.hidden = true;
    const isF1 = Boolean(this.#hostGateway);
    const isReadOnlyMode = this.isReadOnlyNavigationMode;
    if (isReadOnlyMode) {
      this.#create.remove();
      this.#ledger.remove();
      this.#openForm.hidden = false;
      this.#openForm.disabled = !this.dealUuid;
      if (!this.#openForm.isConnected) {
        this.#root.insertBefore(this.#openForm, this.#retry);
      }
    } else {
      this.#openForm.remove();
      this.#openForm.hidden = true;
      if (!this.#create.isConnected && this.#create.parentNode !== this.#root) {
        this.#root.insertBefore(this.#create, this.#list.nextSibling);
      }
      if (!this.#ledger.isConnected && this.#ledger.parentNode !== this.#root) {
        this.#root.insertBefore(this.#ledger, this.#create.nextSibling);
      }
    }
    this.#create.hidden = isReadOnlyMode;
    this.#create.disabled = true;
    // IMPORTANT (C52b): Local reset() MUST NEVER unlock a second draft creation command.
    this.syncF3DraftFromPersistence();
    if (load && this.isConnected && this.dealUuid && (this.#hostGateway || this.#provider)) void this.refresh();
    if (!isF1 && isReadOnlyMode && this.#openForm.isConnected) {
      this.#openForm.disabled = !this.dealUuid;
    }
  }
  #setNotice(state: F1RegisterState, message: string) {
    this.#registerState = state;
    this.#notice.dataset.state = state;
    this.#notice.textContent = message;
  }
  private get client() {
    if (this.#hostGateway) throw new Error('F1 host gateway mode forbids sibling token client');
    if (!this.#provider) throw new Error('Sibling token provider required');
    return new AifinaApiClient('', undefined, this.#provider);
  }
  get seamBasePath() { return this.getAttribute('seam-base-path') ?? '/api/v1/seams/sibling'; }
  private get path() {
    const base = this.seamBasePath.replace(/\/+$/, '');
    if (!/^\/(?!\/)/.test(base) || /[\\?#\s]/.test(base)) throw new Error('Expected a local seam base path');
    return `${base}/deals/${encodeURIComponent(this.dealUuid)}/invoices`;
  }
  private emit(name: string, detail: object) {
    this.dispatchEvent(new CustomEvent('aifina:' + name, {detail, bubbles:true, composed:true}));
  }
  private navigate(target: string) {
    if (this.isReadOnlyNavigationMode) return;
    if (this.#admitted) this.emit('open-full-ledger',{route:target,orgId:this.#org});
  }
  private requestOpenReadForm(invoiceId?: string, revision?: string) {
    if (!this.dealUuid || !UUIDV7_RE.test(this.dealUuid)) {
      this.#setNotice('error', 'Некорректная сделка для открытия формы.');
      return;
    }
    if (invoiceId && !INVOICE_ID_RE.test(invoiceId)) return;
    // Pure navigation only: never calls confirmInvoice or dispatchCommand (C40b, Z285).
    const detail: {
      dealUuid: string;
      mode: 'read';
      invoiceId?: string;
      revision?: string;
      orgId?: string;
      effectsCount: 0;
    } = {
      dealUuid: this.dealUuid,
      mode: 'read',
      effectsCount: 0,
    };
    if (invoiceId) detail.invoiceId = invoiceId;
    if (revision) detail.revision = revision;
    if (this.#org) detail.orgId = this.#org;
    this.emit('open-invoice-form', detail);
  }
  private requestReturn() {
    if (!this.dealUuid) return;
    const detail: { dealUuid: string; invoiceId?: string } = { dealUuid: this.dealUuid };
    if (this.#lastFocusedInvoiceId && INVOICE_ID_RE.test(this.#lastFocusedInvoiceId)) {
      detail.invoiceId = this.#lastFocusedInvoiceId;
    }
    this.emit('return-to-deal', detail);
  }
  private returnToList() {
    const restoreId = this.#lastFocusedInvoiceId;
    this.#selectedPreview = undefined;
    this.#preview.replaceChildren();
    this.#preview.hidden = true;
    if (restoreId && this.#f1Rows.has(restoreId)) {
      const target = Array.from(this.#list.querySelectorAll('li')).find(
        (li) => li.dataset.invoiceId === restoreId,
      );
      target?.focus();
    } else {
      this.#lastFocusedInvoiceId = '';
      this.#list.tabIndex = -1;
      this.#list.focus();
    }
  }

  private render(rows: Map<string, Invoice>) {
    const items = Array.from(rows.values(), r => {
      const item = document.createElement('li');
      item.textContent = [r.kind, r.number, r.status, formatMoneyDto(r.totalGross),
        'НДС ' + formatMoneyDto(r.vat), 'Оплачено ' + formatMoneyDto(r.paid)].filter(Boolean).join(' · ');
      if (r.vaulterRef) {
        const pdf = document.createElement('a');
        pdf.textContent = 'PDF'; pdf.href = r.vaulterRef;
        item.append(' ', pdf);
      }
      return item;
    });
    this.#list.replaceChildren(...items);
    this.#notice.textContent = rows.size ? '' : 'Счетов пока нет';
  }

  private renderF1Rows(rows: Map<string, F1InvoiceRow>) {
    const canOpen = this.#screen?.allowedActions.includes('open') ?? false;
    const items = Array.from(rows.values(), (r) => {
      const item = document.createElement('li');
      item.tabIndex = 0;
      item.dataset.invoiceId = r.invoiceId;
      item.dataset.revision = r.revision;
      item.dataset.number = r.number;
      item.dataset.date = r.date;
      item.dataset.status = r.status;
      item.dataset.currency = r.currency;
      item.dataset.totalGrossMinor = r.totalGross.minor;
      item.dataset.paidMinor = r.paid.minor;
      item.dataset.balanceMinor = r.balance.minor;
      item.textContent = [
        '№' + r.number,
        r.date,
        r.status,
        formatMoneyDto(r.totalGross),
        'Оплачено ' + formatMoneyDto(r.paid),
        'Остаток ' + formatMoneyDto(r.balance),
      ].join(' · ');
      item.addEventListener('keydown', (event) => {
        if (event.key !== 'Enter' || event.target !== item || event.repeat) return;
        event.preventDefault();
        if (canOpen) {
          void this.openInvoice(r.invoiceId, r.revision);
        }
      });
      const openBtn = button('Открыть', () => void this.openInvoice(r.invoiceId, r.revision));
      openBtn.disabled = !canOpen;
      const openFormBtn = button('Открыть форму', () => this.requestOpenReadForm(r.invoiceId, r.revision));
      openFormBtn.dataset.openInvoiceForm = 'true';
      item.append(' ', openBtn, ' ', openFormBtn);
      return item;
    });
    this.#list.replaceChildren(...items);
    if (rows.size > 0) {
      this.#setNotice('ready', '');
    } else {
      this.#setNotice('empty_confirmed', 'Счетов нет');
    }
  }

  private showFailure(message: string, state: F1RegisterState = 'error') {
    this.#admitted = false;
    this.#org = '';
    this.#role = '';
    this.#snapshot = '';
    this.#screen = undefined;
    this.#lastWindow = undefined;
    this.#lastFocusedInvoiceId = '';
    this.#previewingInvoiceId = '';
    this.#rows.clear();
    this.#f1Rows.clear();
    this.#selectedPreview = undefined;
    this.#preview.replaceChildren();
    this.#preview.hidden = true;
    this.#list.replaceChildren();
    this.#create.disabled = true;
    this.#retry.hidden = false;
    this.#back.hidden = !this.#hostGateway;
    this.#setNotice(state, message);
  }

  async openInvoice(invoiceId: string, expectedRevision?: string): Promise<F1InvoiceFormPreview | undefined> {
    const gateway = this.#hostGateway;
    if (!gateway || !this.#admitted || !this.#screen || !this.#lastWindow) return undefined;
    if (!UUIDV7_RE.test(this.dealUuid) || !INVOICE_ID_RE.test(invoiceId)) return undefined;
    const screenActions = this.#screen.allowedActions;
    if (!screenActions.includes('view') && !screenActions.includes('open')) {
      this.showFailure(
        'Недостаточно прав для просмотра счёта. Обратитесь к администратору организации.',
        'contact_admin',
      );
      return undefined;
    }
    if (this.#loading && this.#previewingInvoiceId === invoiceId) return undefined;
    this.cancelInFlight();
    const controller = new AbortController();
    this.#abort = controller;
    this.#previewingInvoiceId = invoiceId;
    this.#lastFocusedInvoiceId = invoiceId;
    const generation = this.#generation, read = ++this.#read;
    const current = () => generation === this.#generation && read === this.#read && !controller.signal.aborted;
    this.#loading = true;
    this.setAttribute('aria-busy', 'true');
    this.#retry.hidden = true;
    this.#back.hidden = true;
    try {
      const preview = await gateway.formPreview(
        {
          dealUuid: this.dealUuid,
          invoiceId,
          version: F1_CONTRACT_VERSION,
          snapshot: this.#snapshot,
          ...(expectedRevision !== undefined ? { revision: expectedRevision } : {}),
        },
        controller.signal,
      );
      if (!current()) return undefined;
      reconcileF1ReadContext({ screen: this.#screen, window: this.#lastWindow, preview });
      if (
        preview.dealUuid !== this.dealUuid ||
        preview.invoiceId !== invoiceId ||
        preview.orgId !== this.#org ||
        preview.role !== this.#role ||
        preview.snapshot !== this.#snapshot ||
        (expectedRevision !== undefined && preview.revision !== expectedRevision)
      ) {
        this.showFailure(
          'Область доступа или версия документа изменились. Обновите список и вернитесь к сделке.',
          'version_conflict',
        );
        return undefined;
      }
      const sourceRow = this.#f1Rows.get(invoiceId);
      if (sourceRow && !previewMatchesRow(preview, sourceRow)) {
        this.showFailure(
          'Состояние или версия документа изменились. Обновите список и вернитесь к сделке.',
          'version_conflict',
        );
        return undefined;
      }
      const previewActions = preview.allowedActions ?? screenActions;
      if (!previewActions.includes('view') && !previewActions.includes('open')) {
        this.showFailure(
          'Недостаточно прав для просмотра счёта. Обратитесь к администратору организации.',
          'contact_admin',
        );
        return undefined;
      }
      this.#selectedPreview = preview;
      const lines = [
        preview.number !== undefined ? `Счёт №${preview.number}` : preview.invoiceId,
        preview.date,
        preview.status,
        preview.totalGross ? formatMoneyDto(preview.totalGross) : undefined,
        preview.paid ? 'Оплачено ' + formatMoneyDto(preview.paid) : undefined,
        preview.balance ? 'Остаток ' + formatMoneyDto(preview.balance) : undefined,
      ].filter(Boolean);
      const backToList = button('Вернуться к списку', () => this.returnToList());
      backToList.dataset.returnList = 'true';
      this.#preview.replaceChildren(document.createTextNode(lines.join(' · ') + ' '), backToList);
      this.#preview.hidden = false;
      this.#setNotice(this.#f1Rows.size > 0 ? 'ready' : 'empty_confirmed', '');
      if (screenActions.includes('open') && previewActions.includes('open')) {
        const target: F1InvoiceOpenTarget = createF1InvoiceOpenTarget({
          dealUuid: preview.dealUuid,
          invoiceId: preview.invoiceId,
          orgId: preview.orgId,
          role: preview.role,
          snapshot: preview.snapshot,
          revision: preview.revision,
          version: F1_CONTRACT_VERSION,
        });
        this.emit('open-invoice', target);
      }
      return preview;
    } catch (error) {
      if (current()) {
        const classified = classifyF1Error(error, 0);
        this.showFailure(classified.message, classified.state);
      }
      return undefined;
    } finally {
      if (this.#abort === controller) {
        this.#abort = undefined;
        this.#loading = false;
        this.#previewingInvoiceId = '';
        this.removeAttribute('aria-busy');
      }
    }
  }

  private async refreshF1(gateway: F1HostGateway) {
    this.cancelInFlight();
    const controller = new AbortController();
    this.#abort = controller;
    const generation = this.#generation, read = ++this.#read;
    const current = () => generation === this.#generation && read === this.#read && !controller.signal.aborted;
    this.#loading = true;
    this.setAttribute('aria-busy', 'true');
    this.#retry.hidden = true;
    this.#back.hidden = true;
    this.#setNotice('loading', 'Загрузка…');
    let pageIndex = 0;
    try {
      const screen = await gateway.getInvoiceScreen({ version: F1_UI_SCHEMA_VERSION }, controller.signal);
      if (!current()) return;
      if (!screen.allowedActions.some((a) => a === 'view' || a === 'open')) {
        throw Object.assign(new Error('Недостаточно прав для просмотра счетов.'), {
          status: 403,
          code: 'aifina.authz.denied',
        });
      }
      const rows = new Map<string, F1InvoiceRow>();
      const fingerprints = new Map<string, string>();
      const seen = new Set<string>();
      let cursor: string | null = null;
      let snapshot: string | undefined;
      let lastWindow: F1InvoiceGridWindowPage | undefined;
      do {
        const page = await gateway.gridWindow(
          {
            dealUuid: this.dealUuid,
            version: F1_CONTRACT_VERSION,
            limit: F1_MAX_PAGE_LIMIT,
            ...(snapshot !== undefined ? { snapshot } : {}),
            ...(cursor !== null ? { cursor } : {}),
          },
          controller.signal,
        );
        if (!current()) return;
        reconcileF1ReadContext({ screen, window: page });
        if (snapshot !== undefined && page.snapshot !== snapshot) {
          throw Object.assign(new Error('Версия снимка изменилась. Повторите загрузку.'), {
            status: 409,
            code: SNAPSHOT_STALE_CODE,
          });
        }
        snapshot = page.snapshot;
        lastWindow = page;
        for (const row of page.rows) {
          const fp = rowFingerprint(row);
          const prevFp = fingerprints.get(row.invoiceId);
          if (prevFp !== undefined && prevFp !== fp) {
            throw Object.assign(new Error('Конфликт версий строки. Повторите загрузку.'), {
              status: 409,
              code: SNAPSHOT_STALE_CODE,
            });
          }
          fingerprints.set(row.invoiceId, fp);
          rows.set(row.invoiceId, row);
        }
        cursor = page.nextCursor;
        if (cursor && seen.has(cursor)) {
          throw Object.assign(new Error('Repeated invoice cursor'), {
            code: 'aifina.f1.repeated_cursor',
          });
        }
        if (cursor) seen.add(cursor);
        pageIndex++;
      } while (cursor);
      if (!current()) return;
      this.#screen = screen;
      this.#lastWindow = lastWindow;
      this.#org = screen.orgId;
      this.#role = screen.role;
      this.#snapshot = snapshot ?? '';
      this.#f1Rows = rows;
      this.#admitted = true;
      this.#create.remove();
      this.#ledger.remove();
      this.#create.hidden = true;
      this.#create.disabled = true;
      this.renderF1Rows(rows);
    } catch (error) {
      if (current()) {
        const classified = classifyF1Error(error, pageIndex);
        this.showFailure(classified.message, classified.state);
      }
    } finally {
      if (this.#abort === controller) {
        this.#abort = undefined;
        this.#loading = false;
        this.removeAttribute('aria-busy');
      }
    }
  }

  async refresh() {
    if (this.#hostGateway) {
      await this.refreshF1(this.#hostGateway);
      return;
    }
    const generation = this.#generation, read = ++this.#read;
    const current = () => generation === this.#generation && read === this.#read;
    try {
      const rows = new Map<string, Invoice>();
      const seen = new Set<string>();
      let cursor: string | null = null;
      let org = this.#org;
      do {
        const response = await this.client.request(this.path + (cursor ? '?cursor=' + encodeURIComponent(cursor) : ''));
        const page: Register = await response.json();
        if (!current()) return;
        if (page.data.dealUuid !== this.dealUuid || typeof page.data.orgId !== 'string' ||
            !page.data.orgId || (org && page.data.orgId !== org)) {
          this.reset(false);
          this.#notice.textContent = 'Deal scope mismatch';
          return;
        }
        org = page.data.orgId;
        for (const item of page.data.invoices) rows.set(item.invoiceId, {...item,
          vaulterRef:typeof item.vaulterRef === 'string' && /^vault:\/\/sha256\/[a-f0-9]{64}$/.test(item.vaulterRef) ? item.vaulterRef : null,
          totalGross:parseMoneyDto(item.totalGross), vat:parseMoneyDto(item.vat), paid:parseMoneyDto(item.paid)});
        cursor = page.meta.nextCursor;
        if (cursor && seen.has(cursor)) throw new Error('Repeated invoice cursor');
        if (cursor) seen.add(cursor);
      } while (cursor);
      const previous = this.#rows;
      this.#rows = rows; this.#org = org; this.#admitted = true; this.render(rows); this.#create.disabled = this.#busy;
      for (const r of rows.values()) {
        if (!current()) return;
        const old = previous.get(r.invoiceId);
        if (issued.has(r.status) && (this.#created.delete(r.invoiceId) || old?.status === 'DRAFT'))
          this.emit('invoice-created', {invoiceId:r.invoiceId, invoiceNumber:r.number, totalGrossMinor:BigInt(r.totalGross.minor),
            vatMinor:BigInt(r.vat.minor), sbpQrPayload:r.sbpQrPayload ?? null, vaulterPdfNodeUuid:r.vaulterRef});
        if (current() && old && (r.status === 'PARTIAL' || r.status === 'PAID') && (old.status !== r.status || old.paid.minor !== r.paid.minor))
          this.emit('payment-settled',{dealUuid:this.dealUuid, paidMinor:BigInt(r.paid.minor),status:r.status});
      }
    } catch (error) { if (current()) this.#notice.textContent = String(error); }
  }

  private abortF3Request() {
    ++this.#f3Seq;
    this.#f3Abort?.abort();
    this.#f3Abort = undefined;
    this.#f3Busy = false;
  }

  private persistF3State(basis: F3DraftBasisDescriptor, message: string) {
    persistedF3AttemptStates.set(
      f3BasisStorageKey(basis),
      Object.freeze({
        stage: this.#f3Stage,
        message,
        attemptId: this.#f3AttemptId,
        invoiceId: this.#f3InvoiceId,
        cmdReceiptId: this.#f3ReceiptId,
        documentVersion: this.#f3DocVersion,
        createAttempted: this.#f3CreateAttempted,
        policyEpoch: basis.policyEpoch,
        rightsVersion: this.#f3RightsVersion,
        orgId: basis.orgId,
        dealUuid: basis.dealUuid,
      }),
    );
    this.#draftStatus.textContent = message;
  }

  private syncF3DraftFromPersistence() {
    this.abortF3Request();
    this.#f3DraftViewOpen = false;
    this.#draftDetail.hidden = true;
    this.#draftDetail.replaceChildren();
    const basis = this.#f3Basis;
    if (!basis) {
      this.#draftPanel.remove();
      this.#draftPanel.hidden = true;
      this.#f3Stage = 'idle';
      this.#f3AttemptId = null;
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.#f3CreateAttempted = false;
      this.#f3RightsVersion = null;
      return;
    }
    if (!this.#draftPanel.isConnected) {
      this.#root.insertBefore(this.#draftPanel, this.#notice);
    }

    const saved = persistedF3AttemptStates.get(f3BasisStorageKey(basis));
    if (saved && saved.orgId === basis.orgId && saved.dealUuid === basis.dealUuid) {
      // Never expose an earlier policyEpoch's committed/pending details until a fresh read confirms them.
      if (saved.policyEpoch !== basis.policyEpoch) {
        this.#f3Stage = 'unknown';
        this.#f3AttemptId = null;
        this.#f3InvoiceId = null;
        this.#f3ReceiptId = null;
        this.#f3DocVersion = null;
        this.#f3CreateAttempted = saved.createAttempted;
        this.#f3RightsVersion = basis.rightsVersion ?? basis.policyEpoch;
        this.#draftStatus.textContent = 'Права изменились. Старый ответ скрыт — уточните результат.';
      } else {
        this.#f3Stage = saved.stage;
        this.#f3AttemptId = saved.attemptId;
        this.#f3InvoiceId = saved.invoiceId;
        this.#f3ReceiptId = saved.cmdReceiptId;
        this.#f3DocVersion = saved.documentVersion;
        this.#f3CreateAttempted = saved.createAttempted;
        this.#f3RightsVersion = saved.rightsVersion;
        this.#draftStatus.textContent = saved.message;
      }
    } else {
      this.#f3Stage = 'idle';
      this.#f3AttemptId = null;
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.#f3CreateAttempted = false;
      this.#f3RightsVersion = basis.rightsVersion ?? basis.policyEpoch;
      this.#draftStatus.textContent = '';
    }
    this.renderF3DraftPanel();
  }

  private renderF3DraftPanel() {
    const basis = this.#f3Basis;
    if (!basis) {
      this.#draftPanel.hidden = true;
      return;
    }
    if (
      !basis.f3DeliveryEnabled &&
      basis.leaderMode !== 'unknown' &&
      this.#f3Stage === 'idle'
    ) {
      this.#f3Stage = 'paused_f3_disabled';
    }
    this.#draftPanel.hidden = false;
    const formattedAmount = formatMoneyDto(basis.totalGross);
    this.#draftPanel.dataset.draftBasis = `${basis.sourceKind}:${basis.sourceId}:${basis.settlementPartId}`;
    this.#draftPanel.dataset.draftRevision = String(basis.revision);
    this.#draftPanel.dataset.draftAmount = basis.totalGross.minor;
    this.#draftPanel.dataset.draftMode = basis.leaderMode;
    this.#draftPanel.dataset.draftState = this.#f3Stage;
    this.#draftSummary.textContent = `Основание: ${basis.sourceKind} ${basis.sourceId} / ${basis.settlementPartId} · Редакция ${basis.revision} · Сумма ${formattedAmount}`;

    const isManualAllowed =
      basis.leaderMode === 'manual_command' &&
      basis.f3WriteAdmitted === true &&
      basis.f3DeliveryEnabled === true &&
      !this.#f3CreateAttempted &&
      this.#f3Stage === 'idle' &&
      !this.#f3Busy &&
      Boolean(this.#f3Gateway);

    const needsReconcileFirst =
      basis.leaderMode === 'event' ||
      (!basis.f3DeliveryEnabled && basis.leaderMode !== 'unknown') ||
      this.#f3CreateAttempted ||
      this.#f3Stage === 'pending' ||
      this.#f3Stage === 'unknown' ||
      this.#f3Stage === 'unavailable' ||
      this.#f3Stage === 'paused_f3_disabled';

    this.#createDraft.hidden = !isManualAllowed;
    this.#createDraft.disabled = !isManualAllowed;
    this.#reconcileDraft.hidden = !needsReconcileFirst && this.#f3Stage !== 'conflict';
    this.#reconcileDraft.disabled = this.#f3Busy || !this.#f3Gateway;
    const canOpen =
      this.#f3Stage === 'committed' &&
      Boolean(this.#f3InvoiceId) &&
      Boolean(this.#f3ReceiptId);
    this.#openDraft.hidden = !canOpen;
    this.#openDraft.disabled = !canOpen;
    this.#draftBack.hidden = !this.#f3DraftViewOpen;

    if ((this.#f3Stage === 'idle' || this.#f3Stage === 'paused_f3_disabled') && !this.#draftStatus.textContent) {
      if (basis.leaderMode === 'unknown') {
        this.#draftStatus.textContent = 'Режим создания не определён — запись закрыта.';
      } else if (basis.leaderMode === 'event') {
        this.#draftStatus.textContent = basis.delegationApproved === false
          ? 'Ведущее событие без делегации — создание недоступно. Уточните результат.'
          : 'Ведущий режим: событие. Сначала нажмите «Уточнить результат».';
      } else if (!basis.f3DeliveryEnabled) {
        this.#draftStatus.textContent = 'Доставка F3 отключена — создание на паузе.';
      } else if (!basis.f3WriteAdmitted) {
        this.#draftStatus.textContent = 'Нет допуска F3 на создание черновика.';
      }
    }
  }

  private applyF3ServerOutcome(basis: F3DraftBasisDescriptor, res: F3DraftServerOutcome): void {
    this.#f3RightsVersion = res.rightsVersion ?? basis.rightsVersion ?? basis.policyEpoch;
    if (res.orgId && res.orgId !== basis.orgId) {
      this.#f3Stage = 'unknown';
      this.#f3AttemptId = null;
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.persistF3State(basis, 'Ответ другой организации скрыт. Уточните результат.');
      return;
    }
    if (res.dealId && res.dealId !== basis.dealUuid) {
      this.#f3Stage = 'conflict';
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.persistF3State(basis, 'Ответ относится к другой сделке и скрыт.');
      return;
    }
    if (
      res.policyEpoch !== undefined &&
      res.policyEpoch !== null &&
      res.policyEpoch !== basis.policyEpoch
    ) {
      this.#f3Stage = 'unknown';
      this.#f3AttemptId = null;
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.persistF3State(basis, 'Права изменились. Старый ответ скрыт — уточните результат.');
      return;
    }
    if (typeof res.attemptId === 'string' && res.attemptId.trim()) {
      this.#f3AttemptId = res.attemptId.trim();
    }
    if (res.outcome === 'committed') {
      if (res.staleFenceToken === true || res.workerCurrent === false) {
        this.#f3Stage = 'unknown';
        this.#f3InvoiceId = null;
        this.#f3ReceiptId = null;
        this.#f3DocVersion = null;
        this.persistF3State(basis, 'Ответ устаревшего обработчика отклонён. Уточните результат.');
        return;
      }
      const docId = typeof res.invoiceId === 'string' ? res.invoiceId.trim() : '';
      const receiptId = typeof res.cmdReceiptId === 'string' ? res.cmdReceiptId.trim() : '';
      const state = typeof res.targetDocState === 'string' ? res.targetDocState.trim() : '';
      const version = res.documentVersion;
      const valid =
        res.digestVerified === true &&
        res.receiptSchemaVersion === '2.0' &&
        F3_DOC_ID_RE.test(docId) &&
        F3_RECEIPT_ID_RE.test(receiptId) &&
        (state === 'DRAFT' || state === 'draft') &&
        typeof version === 'number' &&
        Number.isInteger(version) &&
        version >= 1;
      if (!valid) {
        const isConflict = res.digestVerified === false || (state !== '' && state !== 'DRAFT' && state !== 'draft');
        this.#f3Stage = isConflict ? 'conflict' : 'unknown';
        this.#f3InvoiceId = null;
        this.#f3ReceiptId = null;
        this.#f3DocVersion = null;
        this.persistF3State(
          basis,
          isConflict
            ? 'Расхождение отпечатка или статуса документа — требуется проверка.'
            : 'Неполная квитанция — повторное создание заблокировано.',
        );
        return;
      }
      this.#f3Stage = 'committed';
      this.#f3InvoiceId = docId;
      this.#f3ReceiptId = receiptId;
      this.#f3DocVersion = version;
      // Never assert postedConfirmed on draft receipt (C51/C52b).
      this.persistF3State(basis, 'Черновик сохранён');
      return;
    }
    if (res.outcome === 'pending') {
      this.#f3Stage = 'pending';
      this.persistF3State(basis, 'Уточняем результат');
      return;
    }
    if (res.outcome === 'conflict') {
      this.#f3Stage = 'conflict';
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.persistF3State(basis, res.message?.trim() || 'Конфликт основания или отпечатка.');
      return;
    }
    if (res.outcome === 'forbidden') {
      this.#f3Stage = 'forbidden';
      this.#f3AttemptId = null;
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.persistF3State(basis, 'Недостаточно прав для создания или сверки черновика.');
      return;
    }
    if (res.outcome === 'stale_epoch') {
      this.#f3Stage = 'unknown';
      this.#f3AttemptId = null;
      this.#f3InvoiceId = null;
      this.#f3ReceiptId = null;
      this.#f3DocVersion = null;
      this.persistF3State(basis, 'Права изменились. Старый ответ скрыт.');
      return;
    }
    this.#f3Stage = res.outcome === 'unavailable' ? 'unavailable' : 'unknown';
    this.persistF3State(
      basis,
      res.message?.trim() || 'Результат неизвестен — повторное создание заблокировано.',
    );
  }

  async createDraftF3(): Promise<boolean> {
    const basis = this.#f3Basis;
    const gateway = this.#f3Gateway;
    if (
      !basis ||
      !gateway ||
      basis.leaderMode !== 'manual_command' ||
      basis.f3WriteAdmitted !== true ||
      basis.f3DeliveryEnabled !== true ||
      this.#f3CreateAttempted ||
      this.#f3Stage !== 'idle' ||
      this.#f3Busy
    ) {
      return false;
    }
    this.abortF3Request();
    const seq = this.#f3Seq;
    const controller = new AbortController();
    this.#f3Abort = controller;
    this.#f3Busy = true;
    this.#f3CreateAttempted = true;
    this.#f3Stage = 'pending';
    this.persistF3State(basis, 'Уточняем результат');
    this.renderF3DraftPanel();

    try {
      const res = await gateway.createDraft(
        {
          orgId: basis.orgId,
          dealUuid: basis.dealUuid,
          sourceKind: basis.sourceKind,
          sourceId: basis.sourceId,
          settlementPartId: basis.settlementPartId,
          revision: basis.revision,
          totalGross: basis.totalGross,
          policyEpoch: basis.policyEpoch,
        },
        controller.signal,
      );
      if (seq !== this.#f3Seq || controller.signal.aborted || this.#f3Basis !== basis) return false;
      this.applyF3ServerOutcome(basis, res);
      return (this.#f3Stage as F3DraftStage) === 'committed';
    } catch {
      if (seq !== this.#f3Seq || controller.signal.aborted) return false;
      // Lost response after dispatch: NEVER unlock second create — require reconciliation!
      this.#f3Stage = 'unknown';
      this.persistF3State(basis, 'Ответ потерян. Повторное создание заблокировано — нажмите «Уточнить результат».');
      return false;
    } finally {
      if (this.#f3Abort === controller) {
        this.#f3Abort = undefined;
        this.#f3Busy = false;
      }
      this.renderF3DraftPanel();
    }
  }

  async reconcileDraftF3(): Promise<boolean> {
    const basis = this.#f3Basis;
    const gateway = this.#f3Gateway;
    if (!basis || !gateway || this.#f3Busy) return false;
    this.abortF3Request();
    const seq = this.#f3Seq;
    const controller = new AbortController();
    this.#f3Abort = controller;
    this.#f3Busy = true;
    this.#f3Stage = 'checking';
    this.persistF3State(basis, 'Уточняем результат');
    this.renderF3DraftPanel();

    try {
      const res = await gateway.reconcileAttempt(
        {
          orgId: basis.orgId,
          dealUuid: basis.dealUuid,
          sourceKind: basis.sourceKind,
          sourceId: basis.sourceId,
          settlementPartId: basis.settlementPartId,
          revision: basis.revision,
          policyEpoch: basis.policyEpoch,
        },
        controller.signal,
      );
      if (seq !== this.#f3Seq || controller.signal.aborted || this.#f3Basis !== basis) return false;
      this.applyF3ServerOutcome(basis, res);
      return (this.#f3Stage as F3DraftStage) === 'committed';
    } catch {
      if (seq !== this.#f3Seq || controller.signal.aborted) return false;
      this.#f3Stage = 'unavailable';
      this.persistF3State(basis, 'Сервис сверки недоступен. Повторное создание заблокировано.');
      return false;
    } finally {
      if (this.#f3Abort === controller) {
        this.#f3Abort = undefined;
        this.#f3Busy = false;
      }
      this.renderF3DraftPanel();
    }
  }

  openVerifiedDraftF3(): boolean {
    const basis = this.#f3Basis;
    if (!basis || this.#f3Stage !== 'committed' || !this.#f3InvoiceId || !this.#f3ReceiptId || this.#f3DocVersion === null) {
      return false;
    }
    this.#f3DraftViewOpen = true;
    this.#draftDetail.hidden = false;
    this.#draftDetail.textContent = `Черновик ${this.#f3InvoiceId} · Квитанция ${this.#f3ReceiptId} · DRAFT v${this.#f3DocVersion}`;
    this.#draftBack.hidden = false;
    this.#draftBack.focus();
    this.emit('open-verified-draft', {
      dealUuid: basis.dealUuid,
      invoiceId: this.#f3InvoiceId,
      cmdReceiptId: this.#f3ReceiptId,
      documentVersion: this.#f3DocVersion,
      stage: 'draft_saved',
      targetDocState: 'DRAFT',
      postedConfirmed: false,
      retryAllowed: false,
      commandsSent: 0,
    });
    return true;
  }

  closeVerifiedDraftF3(): void {
    const basis = this.#f3Basis;
    this.#f3DraftViewOpen = false;
    this.#draftDetail.hidden = true;
    this.#draftDetail.replaceChildren();
    this.#draftBack.hidden = true;
    this.#openDraft.focus();
    if (basis) {
      this.emit('return-to-deal', {
        dealUuid: basis.dealUuid,
        invoiceId: this.#f3InvoiceId ?? undefined,
      });
    }
  }

  private async issue() {
    if (this.isReadOnlyNavigationMode || this.#busy || !this.#admitted) return;
    if (!this.confirmInvoice && !this.#pending) {
      this.navigate(route + '/new?dealUuid=' + encodeURIComponent(this.dealUuid)); return;
    }
    const generation = this.#generation;
    this.#busy = true; this.#create.disabled = true;
    try {
      if (!this.#pending) {
        const fields = await this.confirmInvoice?.(this.dealUuid);
        if (!fields || generation !== this.#generation) return;
        this.#pending = {fields:structuredClone(fields), key:crypto.randomUUID()};
      }
      const result = await this.client.dispatchCommand<{data:{invoiceId:string};meta:{cmdReceiptId:string}}>(
        this.path, this.#pending.fields, this.#pending.key);
      if (generation !== this.#generation) return;
      if (!result.meta.cmdReceiptId || !result.data.invoiceId) throw new Error('Missing document receipt');
      this.#pending = undefined;
      this.#created.add(result.data.invoiceId);
      await this.refresh();
    } catch (error) { if (generation === this.#generation) this.#notice.textContent = String(error); }
    finally { if (generation === this.#generation) {this.#busy = false; this.#create.disabled = false;} }
  }
}

if (!customElements.get('aifina-deal-invoices')) customElements.define('aifina-deal-invoices', DealInvoices);
