// @vitest-environment happy-dom
import {act} from 'react';
import {createRoot} from 'react-dom/client';
import {expect, it, vi} from 'vitest';
import {App} from '../App';
import {AfHitlApprovalDrawer} from './AfHitlApprovalDrawer';

it('keeps confirmations on one proposal, forgets submitted proofs and aborts on close', async () => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT: true});
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const requests: RequestInit[] = [];
  let finish!: (r: Response) => void;
  vi.stubGlobal('fetch', (_url: string, init: RequestInit) => {
    requests.push(init);
    return new Promise<Response>(resolve => { finish = resolve; });
  });
  const enter = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!.call(el, value);
    el.dispatchEvent(new Event('input', {bubbles: true}));
  });
  const submit = () => act(async () => { host.querySelector('button')!.click(); });
  const challenge = (value: string) => act(async () => {
    finish(Response.json({result: {resultType: 'input_required', challenge: value}}));
  });
  try {
    await act(async () => root.render(<AfHitlApprovalDrawer/>));
    const input = host.querySelector('textarea')!;
    await enter(input, 'private-payload');
    expect(host.textContent).not.toContain('private-payload');
    const before = {minor: '9007199254740993', currency: 'EUR'};
    await enter(input, JSON.stringify({
      requestState: 'state', arguments: {cost_account: 'account'},
      proposal: {targetId: 'target', preview: {before, after: before}},
    }));
    expect(host.textContent).toContain(before.minor);
    await submit();
    expect(input.disabled).toBe(true);
    await challenge('first');
    const proof = () => host.querySelector<HTMLInputElement>('input[type=password]')!;
    await enter(proof(), 'private-proof');
    await submit();
    expect(requests[1]?.body).toContain('private-proof');
    await challenge('next');
    expect(proof().value).toBe('');
    await submit();
    expect(requests[2]?.body).not.toContain('proofToken');
    await act(async () => finish(Response.json({detail: 'private-error'}, {status: 503})));
    expect(host.textContent).toContain('Confirmation failed');
    expect(host.textContent).not.toContain('private-error');
    await submit();
    expect(requests.at(-1)?.signal?.aborted).toBe(false);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
  expect(requests.at(-1)?.signal?.aborted).toBe(true);
});

it('resets the open approval drawer and aborts pending confirmation when org changes', async () => {
  Object.assign(globalThis, {IS_REACT_ACT_ENVIRONMENT: true});
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const requests: RequestInit[] = [];
  vi.stubGlobal('fetch', (_url: string, init: RequestInit) => {
    requests.push(init);
    return new Promise<Response>(() => {});
  });
  const enter = (el: HTMLTextAreaElement, value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!.call(el, value);
    el.dispatchEvent(new Event('input', {bubbles: true}));
  });
  const renderOrg = (orgId: string) => act(async () => root.render(
    <App
      brandContext={{partnerFirmId: null, orgId, dtcgBrandTokensJcs: null}}
      transport={{window: () => new Promise(() => {}), edit: () => new Promise(() => {})}}
    />,
  ));
  try {
    await renderOrg('org_01J9Z8K4M2N6P8Q0R2S4T6V8W0');
    await act(async () => {
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Review proposal')!.click();
    });
    const before = {minor: '100', currency: 'EUR'};
    await enter(host.querySelector('textarea')!, JSON.stringify({
      requestState: 'org1-state', arguments: {cost_account: 'account'},
      proposal: {targetId: 'doc-org1', preview: {before, after: before}},
    }));
    expect(host.textContent).toContain('doc-org1');
    await act(async () => {
      [...host.querySelectorAll('button')].find(b => b.textContent === 'Approve')!.click();
    });
    expect(requests.at(-1)?.signal?.aborted).toBe(false);
    await renderOrg('org_01J9Z8K4M2N6P8Q0R2S4T6V8W1');
    expect(requests.at(-1)?.signal?.aborted).toBe(true);
    expect(host.textContent).not.toContain('doc-org1');
    expect(host.querySelector('textarea')!.value).toBe('');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
