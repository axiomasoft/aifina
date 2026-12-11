// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AfIframeSandboxHost, type AfKillReason } from '../AfIframeSandboxHost';
import { assertFirstPartyModuleFederation } from '../mfFirstPartyGuard';

describe('SEP-1865 AfIframeSandboxHost & mfFirstPartyGuard', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('enforces sandbox, opaque origin pin, protocol bans, debounce, capability mint, and kill-switch', async () => {
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
    vi.useFakeTimers();

    const onToolCall = vi.fn(async () => ({ ok: true }));
    const onMintCapability = vi.fn(async () => ({
      capabilityToken: 'af_cap_testtoken',
      expiresAtEpochMs: 1_700_000_060_000,
    }));
    const onOpenLink = vi.fn(async () => undefined);
    const onFocusExit = vi.fn();

    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    const renderHost = async (killReason?: AfKillReason): Promise<void> => {
      await act(async () => {
        root.render(
          <AfIframeSandboxHost
            extensionId="ext_01J00000000000000000000051"
            proxyOrigin="https://ext1.apps.aifina.ru"
            proxySrc="https://ext1.apps.aifina.ru/proxy"
            maxHeightPx={500}
            onToolCall={onToolCall}
            onMintCapability={onMintCapability}
            onOpenLink={onOpenLink}
            onFocusExit={onFocusExit}
            killReason={killReason}
          />,
        );
      });
    };

    try {
      await renderHost();
      const frame = host.querySelector('iframe');
      expect(frame).not.toBeNull();
      expect(frame?.getAttribute('sandbox')).toBe('allow-scripts');

      const guest = window;
      Object.defineProperty(frame, 'contentWindow', { value: guest, configurable: true });
      const postSpy = vi.spyOn(guest, 'postMessage').mockImplementation(() => undefined);

      const send = async (origin: string, source: Window | null, data: unknown): Promise<void> => {
        await act(async () => {
          window.dispatchEvent(new MessageEvent('message', { origin, source, data }));
          await Promise.resolve();
        });
      };

      // Reject non-opaque origin and null source
      await send('https://ext1.apps.aifina.ru', guest, { jsonrpc: '2.0', id: 1, method: 'ui/initialize' });
      await send('null', null, { jsonrpc: '2.0', id: 2, method: 'ui/initialize' });
      expect(postSpy).not.toHaveBeenCalled();

      // Ban ui/message (-32601)
      await send('null', guest, { jsonrpc: '2.0', id: 3, method: 'ui/message', params: { text: 'hi' } });
      expect(postSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ id: 3, error: expect.objectContaining({ code: -32601 }) }),
        '*',
      );

      // Ban nested org_id / tenantId (-32602)
      await send('null', guest, {
        jsonrpc: '2.0',
        id: 4,
        method: 'tools/call',
        params: { name: 'aifina.query', arguments: { nested: { tenantId: 'spoof' } } },
      });
      expect(postSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ id: 4, error: expect.objectContaining({ code: -32602 }) }),
        '*',
      );

      // Reject tools/call before ui/notifications/initialized (-32001)
      await send('null', guest, {
        jsonrpc: '2.0',
        id: 5,
        method: 'tools/call',
        params: { name: 'aifina.query', arguments: {} },
      });
      expect(postSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ id: 5, error: expect.objectContaining({ code: -32001 }) }),
        '*',
      );

      // Complete handshake
      await send('null', guest, { jsonrpc: '2.0', id: 6, method: 'ui/initialize', params: {} });
      expect(postSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ id: 6, result: expect.objectContaining({ protocolVersion: '2026-01-26' }) }),
        '*',
      );
      await send('null', guest, { jsonrpc: '2.0', method: 'ui/notifications/initialized', params: {} });

      // Trailing 150ms resize debounce clamped to maxHeightPx
      const wrapper = host.firstElementChild as HTMLDivElement;
      await send('null', guest, { jsonrpc: '2.0', method: 'ui/notifications/size-changed', params: { height: 420 } });
      await act(async () => {
        vi.advanceTimersByTime(100);
      });
      expect(wrapper.style.height).toBe('360px');
      await send('null', guest, { jsonrpc: '2.0', method: 'ui/notifications/size-changed', params: { height: 900 } });
      await act(async () => {
        vi.advanceTimersByTime(150);
      });
      expect(wrapper.style.height).toBe('500px');

      // Capability mint validation (bad TTL -> -32602, valid -> minted)
      await send('null', guest, {
        jsonrpc: '2.0',
        id: 7,
        method: 'aifina/capability/mint',
        params: { scopes: ['docs:invoice:read'], ttlSeconds: 10 },
      });
      expect(postSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ id: 7, error: expect.objectContaining({ code: -32602 }) }),
        '*',
      );
      await send('null', guest, {
        jsonrpc: '2.0',
        id: 8,
        method: 'aifina/capability/mint',
        params: { scopes: ['docs:invoice:read'], ttlSeconds: 60 },
      });
      expect(onMintCapability).toHaveBeenCalledWith(['docs:invoice:read'], 60);

      // ADMIN_PARK sends ui/resource-teardown and unmounts after 200ms
      await renderHost('ADMIN_PARK');
      expect(postSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ method: 'ui/resource-teardown', params: { reason: 'PARKED_BY_KILL_SWITCH' } }),
        '*',
      );
      expect(host.querySelector('iframe')).not.toBeNull();
      await act(async () => {
        vi.advanceTimersByTime(200);
      });
      expect(host.querySelector('iframe')).toBeNull();
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });

  it('unmounts immediately on SECURITY_REVOKED and blocks 3rd-party MF 2.0', async () => {
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    const noop = async (): Promise<never> => {
      throw new Error('unused');
    };
    try {
      await act(async () => {
        root.render(
          <AfIframeSandboxHost
            extensionId="ext_01J00000000000000000000052"
            proxyOrigin="https://ext2.apps.aifina.ru"
            proxySrc="https://ext2.apps.aifina.ru/proxy"
            onToolCall={noop}
            onMintCapability={noop}
            onOpenLink={async () => undefined}
            onFocusExit={() => undefined}
            killReason="SECURITY_REVOKED"
          />,
        );
      });
      expect(host.querySelector('iframe')).toBeNull();
      expect(() => assertFirstPartyModuleFederation('first_party', 'configs/trade')).not.toThrow();
      expect(() => assertFirstPartyModuleFederation('third_party', 'configs/trade')).toThrow(
        /ERR_MF_THIRD_PARTY_FORBIDDEN/,
      );
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });
});
