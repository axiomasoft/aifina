import {test,expect} from '@playwright/test';
import {grid} from './workspace';

test('50 open and close cycles release grid sessions, observers and DOM',async({page})=>{
  test.setTimeout(120_000);
  let closes=0;
  await page.route('**/analytics/grid-session/close',async route=>{
    expect(route.request().headers()['x-axioma-csrf']).toBe('browser-nonce');
    expect(route.request().postDataJSON()).toEqual({gridSessionId:'grid_00000000000000000000000001'});
    closes++;
    await route.fulfill({status:204});
  });
  const cdp=await page.context().newCDPSession(page);
  await cdp.send('HeapProfiler.enable');
  await cdp.send('DOM.enable');
  // Vue runtime-dom allocates one templateContainer before login. Track its exact CDP identity.
  const runtime=new Set<number>();
  const errors=await grid(page,100_000,async()=>{
    await cdp.send('HeapProfiler.collectGarbage');
    const before=await cdp.send('DOM.getDetachedDomNodes');
    for(const {treeNode} of before.detachedNodes) {
      expect(treeNode.nodeName).toBe('TEMPLATE');
      runtime.add(treeNode.backendNodeId);
    }
    expect(runtime.size).toBeLessThanOrEqual(1);
  });
  async function snapshot(cycles:number) {
    await page.evaluate(()=>new Promise<void>(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()))));
    await cdp.send('HeapProfiler.collectGarbage');
    await cdp.send('HeapProfiler.takeHeapSnapshot',{reportProgress:false});
    const {usedSize}=await cdp.send('Runtime.getHeapUsage');
    const dom=await cdp.send('DOM.getDetachedDomNodes');
    const detachedNodes=dom.detachedNodes.filter(n=>!runtime.has(n.treeNode.backendNodeId));
    console.log({cycles,usedSize,detached:detachedNodes.length});
    expect(detachedNodes.map(n=>n.treeNode.nodeName)).toEqual([]);
    return usedSize;
  }
  const button=(name:string)=>page.getByRole('button',{name,exact:true});
  await button('reports').click();
  await expect.poll(()=>closes).toBe(1);
  const baseline=await snapshot(0);
  for(let i=1;i<=50;i++) {
    await button('primary_docs').click();
    await expect(page.getByLabel('Цена').first()).toBeVisible();
    await button('reports').click();
    await expect(page.getByRole('grid')).toHaveCount(0);
    if(i===25||i===50){
      await expect.poll(()=>closes).toBe(i+1);
      expect(await snapshot(i)-baseline).toBeLessThanOrEqual(15*1024*1024);
    }
  }
  expect(errors).toEqual([]);
});
