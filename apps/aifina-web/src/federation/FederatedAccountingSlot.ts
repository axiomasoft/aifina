import {createApp, type App} from 'vue';
import {AfFormRenderer} from '../ui-schema/AfFormRenderer';
import {
  AifinaApiClient,
  validateF1UiSchemaV2,
  type UiSchemaV2,
} from '../transport/apiClient';
import {
  GridWindowError,
  siblingFormTransport,
  type F1HostGateway,
  type FormTransport,
  type WindowPage,
} from '../grid/gridTransport';

export const slotId = 'aifina.nav.accounting';
const roots = new WeakMap<Element, App>();
export function unmount(container: Element): void {
  roots.get(container)?.unmount();
  roots.delete(container);
}

function f1ReadOnlyFormTransport(gateway: F1HostGateway, dealUuid: string, version: 'v1' = 'v1'): FormTransport {
  const denyWrite = () =>
    Promise.reject(
      new GridWindowError('F1 delegated read forbids commands and edits', {
        status: 403,
        code: 'aifina.authz.denied',
      }),
    );
  return {
    async window(input, signal): Promise<WindowPage> {
      const limit = Math.min(Math.max(1, input.limit), 50);
      const page = await gateway.gridWindow({ dealUuid, version, limit }, signal);
      return {
        rows: page.rows.map((row) => ({
          key: { sortKey: `${row.date}:${row.number}`, ulid: row.invoiceId },
          cells: {
            invoiceId: { text: row.invoiceId },
            number: { text: row.number },
            date: { text: row.date },
            status: { text: row.status },
            totalGross: row.totalGross,
            paid: row.paid,
            balance: row.balance,
            currency: { text: row.currency },
            revision: { text: row.revision },
          },
        })),
        pinnedFooterRows: [],
        queryEpoch: input.queryEpoch,
        pinnedWatermark: page.snapshot,
        cursor: page.nextCursor ? { sortKey: page.snapshot, ulid: page.nextCursor } : null,
      };
    },
    edit: denyWrite,
    editRef: denyWrite,
    paste: denyWrite,
    rangeKeys: denyWrite,
  };
}

function f2ReadOnlyFormTransport(getSiblingToken?: () => Promise<string>): FormTransport {
  const denyWrite = () =>
    Promise.reject(
      new GridWindowError('F2 read-only profile forbids commands, confirmations, and edits', {
        status: 403,
        code: 'aifina.authz.denied',
      }),
    );
  const base = getSiblingToken
    ? siblingFormTransport(new AifinaApiClient('', undefined, getSiblingToken))
    : null;
  return {
    window: (input, signal) => (base ? base.window(input, signal) : denyWrite()),
    edit: denyWrite,
    editRef: denyWrite,
    paste: denyWrite,
    rangeKeys: denyWrite,
  };
}

export function mount(container: Element, props: {
  route: string;
  schema: UiSchemaV2;
  getSiblingToken?: () => Promise<string>;
  hostGateway?: F1HostGateway;
  dealUuid?: string;
  profile?: 'legacy' | 'f1' | 'f2';
}): () => void {
  const url = new URL(props.route, location.origin);
  if (!props.route.startsWith('/app/accounting/') || url.origin !== location.origin ||
      !url.pathname.startsWith('/app/accounting/')) throw new Error('Invalid accounting route');
  unmount(container);
  let transport: FormTransport;
  let readOnly = false;
  if (props.hostGateway) {
    validateF1UiSchemaV2(props.schema);
    if (!props.dealUuid) throw new Error('F1 host gateway requires dealUuid');
    transport = f1ReadOnlyFormTransport(props.hostGateway, props.dealUuid);
    readOnly = true;
  } else if (props.profile === 'f1' || props.profile === 'f2') {
    // C40b: F1/F2 profiles never gain write/dispatch capability even with a sibling token provider.
    transport = f2ReadOnlyFormTransport(props.getSiblingToken);
    readOnly = true;
  } else {
    if (!props.getSiblingToken) throw new Error('Sibling token provider or hostGateway required');
    transport = siblingFormTransport(new AifinaApiClient('', undefined, props.getSiblingToken));
  }
  const root = createApp(AfFormRenderer, {route:props.route, schema:props.schema, transport, readOnly});
  roots.set(container, root);
  root.mount(container);
  return () => { if (roots.get(container) === root) unmount(container); };
}
