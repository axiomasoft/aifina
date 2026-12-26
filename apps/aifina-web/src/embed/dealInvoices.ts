import {
  AifinaApiClient,
  F1_CONTRACT_VERSION,
  F1_MAX_PAGE_LIMIT,
  F1_UI_SCHEMA_VERSION,
  formatMoneyDto,
  parseMoneyDto,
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

export class DealInvoices extends HTMLElement {
  static observedAttributes = ['deal-uuid', 'seam-base-path'];
  readonly #root = this.attachShadow({mode: 'open'});
  readonly #list = document.createElement('ul');
  readonly #notice = document.createElement('output');
  readonly #create = button('Выставить счёт', () => void this.issue());
  readonly #retry = button('Повторить', () => void this.refresh());
  readonly #preview = document.createElement('section');
  #provider: (() => Promise<string>) | undefined;
  #hostGateway: F1HostGateway | undefined;
  #abort: AbortController | undefined;
  #screen: SiblingInvoiceScreenV2 | undefined;
  #lastWindow: F1InvoiceGridWindowPage | undefined;
  #snapshot = '';
  #role = '';
  #selectedPreview: F1InvoiceFormPreview | undefined;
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
    this.#preview.dataset.preview = 'true';
    this.#preview.hidden = true;
    this.#root.append(this.#list, this.#preview, this.#create, button('В бухгалтерию', () => this.navigate(route)), this.#retry, this.#notice);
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
    this.#preview.replaceChildren();
    this.#preview.hidden = true;
    this.#admitted = false; this.#busy = false; this.#pending = undefined;
    this.#created.clear(); this.#rows.clear(); this.#f1Rows.clear();
    this.#list.replaceChildren(); this.#setNotice('idle', '');
    this.#retry.hidden = true;
    const isF1 = Boolean(this.#hostGateway);
    if (isF1) {
      this.#create.remove();
    } else if (!this.#create.isConnected && this.#create.parentNode !== this.#root) {
      this.#root.insertBefore(this.#create, this.#list.nextSibling);
    }
    this.#create.hidden = isF1;
    this.#create.disabled = true;
    if (load && this.isConnected && this.dealUuid && (this.#hostGateway || this.#provider)) void this.refresh();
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
    if (this.#admitted) this.emit('open-full-ledger',{route:target,orgId:this.#org});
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
    const items = Array.from(rows.values(), (r) => {
      const item = document.createElement('li');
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
      const openBtn = button('Открыть', () => void this.openInvoice(r.invoiceId, r.revision));
      item.append(' ', openBtn);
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
    this.#rows.clear();
    this.#f1Rows.clear();
    this.#selectedPreview = undefined;
    this.#preview.replaceChildren();
    this.#preview.hidden = true;
    this.#list.replaceChildren();
    this.#create.disabled = true;
    this.#retry.hidden = false;
    this.#setNotice(state, message);
  }

  async openInvoice(invoiceId: string, expectedRevision?: string): Promise<F1InvoiceFormPreview | undefined> {
    const gateway = this.#hostGateway;
    if (!gateway || !this.#admitted || !this.#screen || !this.#lastWindow) return undefined;
    this.cancelInFlight();
    const controller = new AbortController();
    this.#abort = controller;
    const generation = this.#generation, read = ++this.#read;
    const current = () => generation === this.#generation && read === this.#read && !controller.signal.aborted;
    this.#loading = true;
    this.setAttribute('aria-busy', 'true');
    this.#retry.hidden = true;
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
      if (preview.orgId !== this.#org || preview.role !== this.#role) {
        this.showFailure('Область доступа изменилась. Повторите загрузку.', 'version_conflict');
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
      this.#preview.textContent = lines.join(' · ');
      this.#preview.hidden = false;
      this.#setNotice(this.#f1Rows.size > 0 ? 'ready' : 'empty_confirmed', '');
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
    this.#setNotice('loading', 'Загрузка…');
    let pageIndex = 0;
    try {
      const screen = await gateway.getInvoiceScreen({ version: F1_UI_SCHEMA_VERSION }, controller.signal);
      if (!current()) return;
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

  private async issue() {
    if (this.#hostGateway || this.#busy || !this.#admitted) return;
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
