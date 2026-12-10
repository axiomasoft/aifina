import {createRoot, type Root} from 'react-dom/client';
import {AfFormRenderer} from '../ui-schema/AfFormRenderer';
import {AifinaApiClient, type UiSchemaV2} from '../transport/apiClient';
import {siblingFormTransport} from '../grid/gridTransport';

export const slotId = 'aifina.nav.accounting';
const roots = new WeakMap<Element, Root>();
export function unmount(container: Element): void {
  roots.get(container)?.unmount();
  roots.delete(container);
}
export function mount(container: Element, props: {
  route: string; schema: UiSchemaV2; getSiblingToken: () => Promise<string>;
}): () => void {
  const url = new URL(props.route, location.origin);
  if (!props.route.startsWith('/app/accounting/') || url.origin !== location.origin ||
      !url.pathname.startsWith('/app/accounting/')) throw new Error('Invalid accounting route');
  unmount(container);
  const root = createRoot(container);
  roots.set(container, root);
  const transport = siblingFormTransport(new AifinaApiClient('', undefined, props.getSiblingToken));
  root.render(<AfFormRenderer route={props.route} schema={props.schema} transport={transport}/>);
  return () => { if (roots.get(container) === root) unmount(container); };
}
