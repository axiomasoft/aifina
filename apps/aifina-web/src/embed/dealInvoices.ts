import {AifinaApiClient, formatMoneyDto, parseMoneyDto, type MoneyDto} from '../transport/apiClient';

type FormFields = Readonly<Record<string, unknown>>;
type Invoice = {invoiceId: string; number: string; kind: string; status: string;
  totalGross: MoneyDto; vat: MoneyDto; paid: MoneyDto; vaulterRef: string | null; sbpQrPayload?: string | null};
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
  #provider: (() => Promise<string>) | undefined;
  #generation = 0;
  #read = 0;
  #org = '';
  #admitted = false;
  #busy = false;
  #rows = new Map<string, Invoice>();
  #pending: {fields: FormFields; key: string} | undefined;
  #created = new Set<string>();
  /** The host opens the Rust-managed document form and returns its confirmed fields. */
  confirmInvoice?: (dealUuid: string) => Promise<FormFields | null>;
  get getSiblingToken() { return this.#provider; }
  set getSiblingToken(fn: (() => Promise<string>) | undefined) {
    this.#provider = fn;
    this.reset();
  }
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
    this.#root.append(this.#list, this.#create, button('В бухгалтерию', () => this.navigate(route)), this.#notice);
  }
  connectedCallback() { this.reset(); }
  disconnectedCallback() { this.reset(); }
  attributeChangedCallback() { this.reset(); }
  private reset(load = true) {
    ++this.#generation;
    if (load) this.#org = '';
    this.#admitted = false; this.#busy = false; this.#pending = undefined;
    this.#created.clear(); this.#rows.clear(); this.#list.replaceChildren(); this.#notice.textContent = '';
    this.#create.disabled = true;
    if (load && this.isConnected && this.dealUuid && this.#provider) void this.refresh();
  }
  private get client() {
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
  async refresh() {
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
    if (this.#busy || !this.#admitted) return;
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
