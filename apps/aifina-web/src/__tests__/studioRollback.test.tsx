// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {expect, it, vi} from 'vitest';
import {parsePrefixedUlid, type UiSchemaV2} from '../transport/apiClient';
import {AfFormRenderer} from '../ui-schema/AfFormRenderer';

function fleet(version: 1 | 2): UiSchemaV2 {
  const details = {
    id: 'details', component: 'AfForm',
    proCodeHookRef: {hookId: `waybill_post_v${version}`},
    children: [{
      id: 'note', component: 'AfField', fieldKind: 'text',
      label: 'legacy_dispatcher_note', readOnly: version === 1,
    }],
  } as const;
  return {
    schemaVersion: 'aifina.ui/v2', schemaId: 'acme.fleet.waybill', entityRef: 'acme.fleet.waybill',
    revisionId: parsePrefixedUlid(`cst_01J0000000000000000000000${version}`),
    title: `Fleet ${version}`, brandOklch: ['0.62', '0.14', '245'],
    root: {id: 'page', component: 'AfPage', children: [
      {id: 'header', component: 'AfSection',
        title: version === 1 ? 'doc.waybill.header.right' : 'doc.waybill.header.left'},
      {id: 'tabs', component: 'AfTabs', title: 'doc.waybill.tabs'},
      details,
      {id: 'widget', component: 'AfWebViewSlot',
        extensionId: 'ext_01J00000000000000000000051', resourceUri: 'ui://waybill/main'},
    ]},
  };
}

it('restores Fleet 1 and remounts the same extension only when the revision changes', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubEnv('VITE_STUDIO_SANDBOX_ORIGIN', 'https://sandbox.example');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const transport = {window: vi.fn(), edit: vi.fn()};
  const mount = (version: 1 | 2) => act(async () => {
    root.render(<AfFormRenderer schema={fleet(version)} transport={transport}/>);
  });
  const component = (name: string) => host.querySelector(`[data-af-component="${name}"]`);
  try {
    await mount(2);
    const obsolete = ['Fleet 2', 'doc.waybill.header.left', 'waybill_post_v2'];
    for (const text of obsolete) expect(host.textContent).toContain(text);
    expect(component('AfField')?.textContent).toBe('legacy_dispatcher_note');
    expect(component('AfField')?.hasAttribute('aria-readonly')).toBe(false);
    const oldFrame = host.querySelector('iframe')!;
    expect(oldFrame.isConnected).toBe(true);
    await mount(2);
    expect(host.querySelector('iframe')).toBe(oldFrame);

    await mount(1);
    for (const text of obsolete) expect(host.textContent).not.toContain(text);
    expect(host.querySelector('h1')?.textContent).toBe('Fleet 1');
    expect(component('AfSection')?.textContent).toBe('doc.waybill.header.right');
    expect(component('AfTabs')?.textContent).toBe('doc.waybill.tabs');
    expect(component('AfForm')?.querySelector('span')?.textContent).toBe('waybill_post_v1');
    expect(component('AfField')?.textContent).toBe('legacy_dispatcher_note');
    expect(component('AfField')?.getAttribute('aria-readonly')).toBe('true');
    expect(oldFrame.isConnected).toBe(false);
    expect(host.querySelectorAll('iframe')).toHaveLength(1);
    expect(new URL(host.querySelector('iframe')!.src).hash).not.toBe(new URL(oldFrame.src).hash);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
  }
});
