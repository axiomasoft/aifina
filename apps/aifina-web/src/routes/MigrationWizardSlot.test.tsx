// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import schema from '../../../../crates/aifina-rs/crates/aifina-migration/src/opening/wizard.json';
import { MigrationWizardSlot } from './MigrationWizardSlot';

it('loads the D73 schema and reads a document difference through its declared route', async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json(schema))
    .mockResolvedValueOnce(Response.json({ difference: { minor: '0', currency: 'RUB' } }));
  vi.stubGlobal('fetch', fetch);
  const host = document.createElement('div');
  const root = createRoot(host);
  const click = async (label: string) => {
    const button = Array.from(host.querySelectorAll('button')).find(b => b.textContent === label);
    expect(button).toBeDefined();
    await act(async () => button!.click());
  };
  try {
    await act(async () => root.render(<MigrationWizardSlot/>));
    expect(host.querySelector('h1')?.textContent).toBe('D73 migration');
    await click('Confirm account mappings');
    expect(host.querySelector('textarea')?.value).toContain('"mappings"');
    await click('Parallel run differences');
    await act(async () => host.querySelector('form')?.dispatchEvent(new Event('submit', { bubbles: true })));
    expect(fetch.mock.calls[1]?.[0]).toBe('/api/v1/migration/diff');
    expect(host.querySelector('pre')?.textContent).toContain('"minor": "0"');
  } finally {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
  }
});
