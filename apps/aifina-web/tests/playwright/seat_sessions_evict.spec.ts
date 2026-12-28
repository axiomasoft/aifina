import {expect, test} from '@playwright/test';
import {build} from 'vite';
import {createServer} from 'node:http';
import {existsSync, readFileSync} from 'node:fs';
import {join} from 'node:path';

// Real Chromium test verifying SeatSessionsPanel DOM + real seatLease.ts HTTP wire protocol:
// - 2 occupied seats (no secrets rendered)
// - soft_evict_pending keeps occupied count at 2 and shows reason/expiry/recheck
// - lost evict response enters unknown_outcome and survives panel unmount/remount without auto-retry
// - confirmed eviction sends expectedFencingSeq + confirm: true, re-reads active(), drops occupied to 1
// - 403 re-read clears stale privileged rows and shows requestId
test('S07b: SeatSessionsPanel DOM confirms eviction, survives unmount on lost evict, and handles 403', async ({browser}) => {
  const ctx = await browser.newContext();
  const port = 4198;
  const baseUrl = `http://127.0.0.1:${port}`;
  const server = createServer((req, res) => {
    const url = req.url ?? '/';
    if (url === '/' || url === '/index.html') {
      res.writeHead(200, {'content-type': 'text/html; charset=utf-8'});
      res.end('<!doctype html><html><body><div id="app"></div></body></html>');
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise<void>(resolve => server.listen(port, '127.0.0.1', resolve));

  const outDir = join(process.cwd(), 'node_modules/.s07b-pw');
  await build({
    configFile: join(process.cwd(), 'tests/playwright/seatSessions.vite.config.mjs'),
    logLevel: 'silent',
  });

  const bundlePath = join(outDir, 's07b-panel.iife.js');
  if (!existsSync(bundlePath)) {
    throw new Error('Expected Playwright bundle for SeatSessionsPanel');
  }
  const bundleCode = readFileSync(bundlePath, 'utf8');

  const nowSecs = Math.floor(Date.now() / 1000);
  const LEASE_1 = 'lse_01J00000000000000000000001';
  const LEASE_2 = 'lse_01J00000000000000000000002';
  const SECRET = 'tok_pw_s07b_secret_never_visible';

  let listMode: 'active' | 'no_status' | '403' = 'active';
  let dropNextEvict = false;
  const evictBodies: Array<Record<string, unknown>> = [];
  const rows = new Map<string, {clientKind: string; expiresAtSecs: number; status: string; fencingSeq: number}>([
    [LEASE_1, {clientKind: 'web_browser', expiresAtSecs: nowSecs + 120, status: 'active', fencingSeq: 1}],
    [LEASE_2, {clientKind: 'flutter_desktop', expiresAtSecs: nowSecs + 150, status: 'active', fencingSeq: 1}],
  ]);

  await ctx.route('**/api/v1/licensing/seats**', async route => {
    const req = route.request();
    const url = req.url();
    if (url.endsWith('/licensing/seats')) {
      if (listMode === '403') {
        await route.fulfill({
          status: 403,
          contentType: 'application/problem+json',
          headers: {'x-request-id': 'req-pw-403'},
          body: JSON.stringify({code: 'SEAT_LEASE_INVALID', status: 403}),
        });
        return;
      }
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(
          [...rows.entries()].map(([leaseId, s]) => (
            listMode === 'no_status'
              ? {
                  leaseId,
                  clientKind: s.clientKind,
                  expiresAtSecs: s.expiresAtSecs,
                  leaseToken: SECRET,
                }
              : {
                  leaseId,
                  clientKind: s.clientKind,
                  expiresAtSecs: s.expiresAtSecs,
                  status: s.status,
                  fencingSeq: s.fencingSeq,
                  leaseToken: SECRET,
                  ...(s.status === 'soft_evict_pending' ? {evictionReason: 'admin_soft_evict'} : {}),
                }
          )),
        ),
      });
      return;
    }
    if (url.endsWith('/evict')) {
      const body = JSON.parse(req.postData() ?? '{}') as Record<string, unknown>;
      evictBodies.push(body);
      if (dropNextEvict) {
        dropNextEvict = false;
        await route.abort('connectionreset');
        return;
      }
      const id = String(body['leaseId'] ?? '');
      const row = rows.get(id);
      if (!row) {
        await route.fulfill({
          status: 403,
          contentType: 'application/problem+json',
          body: JSON.stringify({code: 'SEAT_LEASE_INVALID', status: 403}),
        });
        return;
      }
      if (body['confirm'] === true) {
        rows.delete(id);
        await route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify({status: 'evicted', clientGraceWindow: 0, fencingSeq: row.fencingSeq + 1, released: true}),
        });
        return;
      }
      row.status = 'soft_evict_pending';
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: row.fencingSeq, released: false}),
      });
      return;
    }
    await route.fulfill({status: 404, body: '{}'});
  });

  try {
    const page = await ctx.newPage();
    await page.goto(baseUrl);
    await page.addScriptTag({content: bundleCode});
    await page.evaluate(() => {
      (window as unknown as {S07bPanel: {mountPanel: (id: string, scope: string) => void}}).S07bPanel.mountPanel('#app', 'org_a::instance_admin');
    });

    await expect(page.locator('[data-af-seat-row]')).toHaveCount(2);
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 2');
    expect(await page.textContent('#app')).not.toContain(SECRET);

    // 1. Lost evict response on LEASE_2 -> unknown_outcome survives unmount/remount on live S07a backend (no status field)
    //    and keeps explicit «Подтвердить прекращение» button visible without duplicate auto-retry!
    dropNextEvict = true;
    listMode = 'no_status';
    await page.click(`[data-af-seat-evict-start="${LEASE_2}"]`);
    await page.click(`[data-af-seat-evict-yes="${LEASE_2}"]`);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_2}"]`)).toHaveAttribute('data-af-evict-phase', 'unknown_outcome');
    await expect(page.locator(`[data-af-seat-evict-confirm-final="${LEASE_2}"]`)).toBeVisible();
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 2');
    expect(evictBodies).toHaveLength(1);

    await page.evaluate(() => {
      const mod = (window as unknown as {S07bPanel: {unmountPanel: () => void; mountPanel: (id: string, scope: string) => void}}).S07bPanel;
      mod.unmountPanel();
      mod.mountPanel('#app', 'org_a::instance_admin');
    });
    await expect(page.locator('[data-af-seat-row]')).toHaveCount(2);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_2}"]`)).toHaveAttribute('data-af-evict-phase', 'unknown_outcome');
    await expect(page.locator(`[data-af-seat-evict-confirm-final="${LEASE_2}"]`)).toBeVisible();
    expect(evictBodies).toHaveLength(1); // No duplicate auto-retry!

    // 2. Soft evict LEASE_1 -> still 2 occupied, shows soft_evict_pending!
    listMode = 'active';
    await Promise.all([
      page.waitForResponse(r => r.url().endsWith('/licensing/seats') && r.status() === 200),
      page.click('[data-af-seat-recheck]'),
    ]);
    await page.click(`[data-af-seat-evict-start="${LEASE_1}"]`);
    await page.click(`[data-af-seat-evict-yes="${LEASE_1}"]`);
    await expect(page.locator(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeVisible();
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 2');
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toContainText('soft_evict_pending');
    expect(evictBodies[1]).toEqual({confirm: false, expectedFencingSeq: 1, leaseId: LEASE_1});

    // 3. Confirm eviction of LEASE_1 -> sends expectedFencingSeq + confirm: true, re-reads active(), drops to 1 occupied!
    await page.click(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`);
    await expect(page.locator('[data-af-seat-row]')).toHaveCount(1);
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 1');
    await expect(page.locator('[data-af-seat-sessions-notice="1"]')).toContainText('поколение 2');
    expect(evictBodies[2]).toEqual({confirm: true, expectedFencingSeq: 1, leaseId: LEASE_1});

    // 4. 403 re-read clears stale rows and displays requestId.
    listMode = '403';
    await page.click('[data-af-seat-recheck]');
    await expect(page.locator('[data-af-seat-sessions-error="1"]')).toContainText('req-pw-403');
    await expect(page.locator('[data-af-seat-row]')).toHaveCount(0);
    expect(await page.evaluate(() => JSON.stringify(Object.entries(localStorage)))).not.toContain(SECRET);
    await page.close();
  } finally {
    await ctx.close();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});

test('S07b-B1: lost evict and reread recover without zero-button deadlock (status active, omitted S07a status, awaiting_reread)', async ({browser}) => {
  const ctx = await browser.newContext();
  const server = createServer((req, res) => {
    const url = req.url ?? '/';
    if (url === '/' || url === '/index.html') {
      res.writeHead(200, {'content-type': 'text/html; charset=utf-8'});
      res.end('<!doctype html><html><body><div id="app"></div></body></html>');
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  const port = typeof address === 'object' && address ? address.port : 4199;
  const baseUrl = `http://127.0.0.1:${port}`;

  const outDir = join(process.cwd(), 'node_modules/.s07b-pw');
  await build({
    configFile: join(process.cwd(), 'tests/playwright/seatSessions.vite.config.mjs'),
    logLevel: 'silent',
  });
  const bundleCode = readFileSync(join(outDir, 's07b-panel.iife.js'), 'utf8');

  const nowSecs = Math.floor(Date.now() / 1000);
  const LEASE_1 = 'lse_01J00000000000000000000001';
  const LEASE_2 = 'lse_01J00000000000000000000002';

  let listMode: 'active' | 'no_status' = 'active';
  let dropNextEvict = false;
  let keepLease1Once = false;
  const evictBodies: Array<Record<string, unknown>> = [];
  const rows = new Map<string, {clientKind: string; expiresAtSecs: number; status: string; fencingSeq: number}>([
    [LEASE_1, {clientKind: 'web_browser', expiresAtSecs: nowSecs + 120, status: 'active', fencingSeq: 1}],
    [LEASE_2, {clientKind: 'flutter_desktop', expiresAtSecs: nowSecs + 150, status: 'active', fencingSeq: 1}],
  ]);

  await ctx.route('**/api/v1/licensing/seats**', async route => {
    const req = route.request();
    const url = req.url();
    if (url.endsWith('/licensing/seats')) {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(
          [...rows.entries()].map(([leaseId, s]) => (
            listMode === 'no_status'
              ? {leaseId, clientKind: s.clientKind, expiresAtSecs: s.expiresAtSecs}
              : {
                  leaseId,
                  clientKind: s.clientKind,
                  expiresAtSecs: s.expiresAtSecs,
                  status: s.status,
                  fencingSeq: s.fencingSeq,
                  ...(s.status === 'soft_evict_pending' ? {evictionReason: 'admin_soft_evict'} : {}),
                }
          )),
        ),
      });
      return;
    }
    if (url.endsWith('/evict')) {
      const body = JSON.parse(req.postData() ?? '{}') as Record<string, unknown>;
      evictBodies.push(body);
      if (dropNextEvict) {
        dropNextEvict = false;
        await route.abort('connectionreset');
        return;
      }
      const id = String(body['leaseId'] ?? '');
      const row = rows.get(id);
      if (!row) {
        await route.fulfill({status: 403, contentType: 'application/problem+json', body: JSON.stringify({code: 'SEAT_LEASE_INVALID', status: 403})});
        return;
      }
      if (body['confirm'] === true) {
        if (keepLease1Once && id === LEASE_1) {
          keepLease1Once = false;
          row.fencingSeq = 3;
          await route.fulfill({
            status: 200,
            contentType: 'application/json',
            body: JSON.stringify({status: 'evicted', clientGraceWindow: 0, fencingSeq: 3, released: true}),
          });
          return;
        }
        rows.delete(id);
        await route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify({status: 'evicted', clientGraceWindow: 0, fencingSeq: row.fencingSeq + 1, released: true}),
        });
        return;
      }
      row.status = 'soft_evict_pending';
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({status: 'soft_evict_pending', clientGraceWindow: 900, fencingSeq: row.fencingSeq, released: false}),
      });
      return;
    }
    await route.fulfill({status: 404, body: '{}'});
  });

  try {
    const page = await ctx.newPage();
    await page.goto(baseUrl);
    await page.addScriptTag({content: bundleCode});
    await page.evaluate(() => {
      (window as unknown as {S07bPanel: {mountPanel: (id: string, scope: string) => void}}).S07bPanel.mountPanel('#app', 'org_b1::instance_admin');
    });

    await expect(page.locator('[data-af-seat-row]')).toHaveCount(2);

    // 1. Lost evict on LEASE_1, then reread returns status === 'active' with bumped fencingSeq: 2.
    dropNextEvict = true;
    await page.click(`[data-af-seat-evict-start="${LEASE_1}"]`);
    await page.click(`[data-af-seat-evict-yes="${LEASE_1}"]`);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toHaveAttribute('data-af-evict-phase', 'unknown_outcome');
    await expect(page.locator(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeVisible();

    rows.get(LEASE_1)!.fencingSeq = 2;
    await page.click('[data-af-seat-recheck]');
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toHaveCount(0);
    await expect(page.locator(`[data-af-seat-row="${LEASE_1}"] [data-af-seat-row-status="active"]`)).toContainText('активен');
    await expect(page.locator(`[data-af-seat-evict-start="${LEASE_1}"]`)).toContainText('Завершить сеанс');
    await expect(page.locator('[data-af-seat-sessions-notice="1"]')).toContainText('остаётся активным на сервере');
    expect(evictBodies).toHaveLength(1);

    // Repeating eviction uses fresh fencingSeq: 2.
    await page.click(`[data-af-seat-evict-start="${LEASE_1}"]`);
    await page.click(`[data-af-seat-evict-yes="${LEASE_1}"]`);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toHaveAttribute('data-af-evict-phase', 'soft_evict_pending');
    expect(evictBodies[1]).toEqual({confirm: false, expectedFencingSeq: 2, leaseId: LEASE_1});

    // 2. Lost evict on LEASE_2 with live S07a backend (no status field): unknown_outcome stays, confirm button visible.
    listMode = 'no_status';
    dropNextEvict = true;
    await page.click(`[data-af-seat-evict-start="${LEASE_2}"]`);
    await page.click(`[data-af-seat-evict-yes="${LEASE_2}"]`);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_2}"]`)).toHaveAttribute('data-af-evict-phase', 'unknown_outcome');
    await Promise.all([
      page.waitForResponse(r => r.url().endsWith('/licensing/seats') && r.status() === 200),
      page.click('[data-af-seat-recheck]'),
    ]);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_2}"]`)).toHaveAttribute('data-af-evict-phase', 'unknown_outcome');
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 2');
    await expect(page.locator(`[data-af-seat-evict-confirm-final="${LEASE_2}"]`)).toBeVisible();
    expect(evictBodies).toHaveLength(3);

    // Confirming eviction sends confirm: true and drops LEASE_2 -> occupancy 1.
    await page.click(`[data-af-seat-evict-confirm-final="${LEASE_2}"]`);
    await expect(page.locator('[data-af-seat-row]')).toHaveCount(1);
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 1');
    expect(evictBodies[3]).toEqual({confirm: true, expectedFencingSeq: 1, leaseId: LEASE_2});

    // 3. awaiting_reread when confirmed evict returns released: true but live S07a active() still lists LEASE_1 without status.
    keepLease1Once = true;
    await page.click(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`);
    await expect(page.locator(`[data-af-soft-evict-lease="${LEASE_1}"]`)).toHaveAttribute('data-af-evict-phase', 'awaiting_reread');
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 1');
    await expect(page.locator(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`)).toBeVisible();
    expect(evictBodies[4]).toEqual({confirm: true, expectedFencingSeq: 2, leaseId: LEASE_1});

    // Clicking «Подтвердить прекращение» again sends confirm: true with fencingSeq: 3 -> LEASE_1 removed, occupancy 0.
    await page.click(`[data-af-seat-evict-confirm-final="${LEASE_1}"]`);
    await expect(page.locator('[data-af-seat-row]')).toHaveCount(0);
    await expect(page.locator('[data-af-seat-occupancy="1"]')).toContainText('Занято мест: 0');
    expect(evictBodies[5]).toEqual({confirm: true, expectedFencingSeq: 3, leaseId: LEASE_1});
    await page.close();
  } finally {
    await ctx.close();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});
