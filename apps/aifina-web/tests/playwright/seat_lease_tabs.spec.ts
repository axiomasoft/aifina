import {expect, test} from '@playwright/test';
import {build} from 'vite';
import {createServer} from 'node:http';
import {readFileSync, existsSync} from 'node:fs';
import {join} from 'node:path';

// Real Chromium test: 10 real browser tabs in ONE BrowserContext sharing
// real localStorage, BroadcastChannel, and Web Locks (navigator.locks).
test('S06b: 10 browser tabs share 1 seat, survive closing tabs, handle lost acquire & heartbeat expiry', async ({browser}) => {
  const ctx = await browser.newContext();
  const baseUrl = 'http://127.0.0.1:4197';
  const server = createServer((req, res) => {
    const url = req.url ?? '/';
    if (url === '/' || url === '/index.html') {
      res.writeHead(200, {'content-type': 'text/html; charset=utf-8'});
      res.end('<!doctype html><html><body><div id="app">ready</div></body></html>');
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise<void>(resolve => server.listen(4197, '127.0.0.1', resolve));

  // Bundle the real seatLease.ts module once using Vite library mode in-memory check via dist or esbuild.
  const outDir = join(process.cwd(), 'node_modules/.s06b-pw');
  await build({
    configFile: false,
    logLevel: 'silent',
    build: {
      outDir,
      emptyOutDir: true,
      lib: {
        entry: join(process.cwd(), 'src/transport/seatLease.ts'),
        name: 'SeatLeaseMod',
        formats: ['iife'],
        fileName: () => 'seatLease.iife.js',
      },
      minify: false,
    },
  });
  const bundlePath = join(outDir, 'seatLease.iife.js');
  expect(existsSync(bundlePath)).toBe(true);
  const bundleCode = readFileSync(bundlePath, 'utf8');

  const nowSecs = Math.floor(Date.now() / 1000);
  const state = {
    acquires: 0,
    heartbeats: 0,
    releases: 0,
    actives: 0,
    contexts: new Set<string>(),
    dropFirstAcquire: false,
    failHeartbeat503: false,
    expiresAtSecs: nowSecs + 150,
    fencingSeq: 0,
  };
  const grantPayload = () => ({
    leaseId: 'lse_01J00000000000000000000001',
    leaseToken: 'tok_pw_secret_never_in_storage',
    fencingSeq: state.fencingSeq,
    poolEpoch: 1,
    placementEpoch: 1,
    heartbeatAfterSec: 120,
    expiresAtSecs: state.expiresAtSecs,
  });

  await ctx.route('**/api/v1/licensing/seats**', async route => {
    const req = route.request();
    const url = req.url();
    if (url.endsWith('/licensing/seats')) {
      state.actives += 1;
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(
          state.fencingSeq > 0
            ? [{leaseId: 'lse_01J00000000000000000000001', clientKind: 'web_browser', expiresAtSecs: state.expiresAtSecs}]
            : [],
        ),
      });
      return;
    }
    if (url.endsWith('/acquire')) {
      state.acquires += 1;
      const body = JSON.parse(req.postData() ?? '{}') as {executionContextId?: string};
      if (body.executionContextId) state.contexts.add(body.executionContextId);
      if (state.dropFirstAcquire) {
        state.dropFirstAcquire = false;
        await route.abort('connectionreset');
        return;
      }
      state.fencingSeq += 1;
      state.expiresAtSecs = Math.floor(Date.now() / 1000) + 150;
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(grantPayload()),
      });
      return;
    }
    if (url.endsWith('/heartbeat')) {
      state.heartbeats += 1;
      if (state.failHeartbeat503) {
        await route.fulfill({
          status: 503,
          contentType: 'application/problem+json',
          body: JSON.stringify({code: 'aifina.infra.upstream_unavailable', status: 503}),
        });
        return;
      }
      state.expiresAtSecs = Math.floor(Date.now() / 1000) + 150;
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(grantPayload()),
      });
      return;
    }
    if (url.endsWith('/release')) {
      state.releases += 1;
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({released: true}),
      });
      return;
    }
    await route.fulfill({status: 404, body: '{}'});
  });

  try {
    // Open 10 real browser tabs in the same profile (BrowserContext).
    const pages = [];
    for (let i = 0; i < 10; i++) {
      const p = await ctx.newPage();
      await p.goto(baseUrl);
      await p.addScriptTag({content: bundleCode});
      await p.evaluate(() => {
        const mod = (window as unknown as {SeatLeaseMod: {createSeatLeaseApi: () => unknown; createSeatLeaseManager: (o: unknown) => unknown}}).SeatLeaseMod;
        (window as unknown as {__seatMgr: unknown}).__seatMgr = mod.createSeatLeaseManager({
          api: mod.createSeatLeaseApi(),
          scopeKey: 'org_01J00000000000000000000001',
        });
      });
      pages.push(p);
    }

    // All 10 tabs call acquire() concurrently in real Chromium.
    await Promise.all(
      pages.map(p => p.evaluate(() => (window as unknown as {__seatMgr: {acquire: () => Promise<unknown>}}).__seatMgr.acquire())),
    );
    expect(state.acquires).toBe(1);
    expect(state.contexts.size).toBe(1);

    // Zero leaseToken persisted in localStorage across the profile.
    const rawStorage = await pages[0]!.evaluate(() => JSON.stringify(Object.entries(localStorage)));
    expect(rawStorage).not.toContain('tok_pw_secret_never_in_storage');

    // Close tab 1..9 (including the owner tab!) -> server release MUST NOT fire.
    const ownerIdx = (await Promise.all(
      pages.map(p => p.evaluate(() => (window as unknown as {__seatMgr: {isOwner: () => boolean}}).__seatMgr.isOwner())),
    )).indexOf(true);
    expect(ownerIdx).toBeGreaterThanOrEqual(0);
    const orderedClose = [ownerIdx, ...pages.map((_, i) => i).filter(i => i !== ownerIdx)];
    for (let k = 0; k < 9; k++) {
      const idx = orderedClose[k]!;
      await pages[idx]!.evaluate(() => (window as unknown as {__seatMgr: {release: () => Promise<void>}}).__seatMgr.release());
      await pages[idx]!.close();
    }
    expect(state.releases).toBe(0);

    // Surviving 10th tab owns the lease now and heartbeats cleanly.
    const lastPage = pages[orderedClose[9]!]!;
    expect(await lastPage.evaluate(() => (window as unknown as {__seatMgr: {isOwner: () => boolean}}).__seatMgr.isOwner())).toBe(true);
    await lastPage.evaluate(() => (window as unknown as {__seatMgr: {ensureForWrite: () => Promise<unknown>}}).__seatMgr.ensureForWrite());
    expect(state.heartbeats).toBe(1);

    // Transient 503 heartbeat error before expiry keeps expiry visible and status='error'.
    state.failHeartbeat503 = true;
    const snapErr = await lastPage.evaluate(async () => {
      const m = (window as unknown as {__seatMgr: {ensureForWrite: () => Promise<unknown>; getSnapshot: () => {status: string; expiresAtSecs: number | null}}}).__seatMgr;
      await m.ensureForWrite().catch(() => {});
      return m.getSnapshot();
    });
    expect(snapErr.status).toBe('error');
    expect(snapErr.expiresAtSecs).not.toBeNull();

    // Closing the LAST tab releases the seat on the server.
    await lastPage.evaluate(() => (window as unknown as {__seatMgr: {release: () => Promise<void>}}).__seatMgr.release());
    await lastPage.close();
    expect(state.releases).toBe(1);

    // Separate lost-acquire check: active() MUST be checked before retry.
    const recoveryPage = await ctx.newPage();
    await recoveryPage.goto(baseUrl);
    await recoveryPage.addScriptTag({content: bundleCode});
    state.dropFirstAcquire = true;
    const beforeActives = state.actives;
    await recoveryPage.evaluate(async () => {
      const mod = (window as unknown as {SeatLeaseMod: {createSeatLeaseApi: () => unknown; createSeatLeaseManager: (o: unknown) => unknown}}).SeatLeaseMod;
      const mgr = mod.createSeatLeaseManager({
        api: mod.createSeatLeaseApi(),
        scopeKey: 'org_01J00000000000000000000002',
      }) as {acquire: () => Promise<unknown>};
      await mgr.acquire().catch(() => {});
      (window as unknown as {__recMgr: {acquire: () => Promise<unknown>}}).__recMgr = mgr;
    });
    expect(state.actives).toBe(beforeActives + 1);
    const activesBeforeRetry = state.actives;
    await recoveryPage.evaluate(() => (window as unknown as {__recMgr: {acquire: () => Promise<unknown>}}).__recMgr.acquire());
    expect(state.actives).toBe(activesBeforeRetry + 1);
    await recoveryPage.close();
  } finally {
    await ctx.close();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});
