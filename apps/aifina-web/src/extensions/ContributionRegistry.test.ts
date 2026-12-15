import {expect,it} from 'vitest';
import {ContributionRegistry,type Contribution} from './ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {canonicalBody} from '../transport/canonicalBody';

it('rejects unauthorized slots and fences resolution, new actions, pending work and stale registration',async()=>{
  const registry=new ContributionRegistry(new Map([['doc.alias','nav.sidebar.after']]));
  const keys=await crypto.subtle.generateKey('Ed25519',true,['sign','verify']) as CryptoKeyPair;
  const register=async (targetSlot:string)=>{
    const c:Contribution={moduleId:'transport',generation:1,extensionUlid:'ext_00000000000000000000000001',
      extensionSlug:'pubhub.vendor.transport',trustTier:'verified',priority:1,targetSlot,
      schema:{schemaVersion:'aifina.ui/v2',revisionId:parsePrefixedUlid('cst_00000000000000000000000001'),
        schemaId:'route',entityRef:'route',brandOklch:['0','0','0'],title:'Route',root:{id:'page',component:'AfPage'}}};
    const signature=await crypto.subtle.sign('Ed25519',keys.privateKey,new TextEncoder().encode(canonicalBody(c)));
    await registry.register(c,new Uint8Array(signature),keys.publicKey);
  };
  registry.applyModuleEpoch('transport',{generation:1,state:'ACTIVE'});
  for(const slot of ['nav.sidebar.after','doc.alias'])
    await expect(register(slot)).rejects.toThrow('aifina.ui_plugin.slot_forbidden');
  await register('doc.removed');
  const [item]=registry.resolve('doc.common.extra_attributes');
  expect(item?.extensionSlug).toBe('pubhub.vendor.transport');
  let signal:AbortSignal|undefined;
  const pending=registry.invoke(item!,async s=>{signal=s;return 'late';});
  const start=performance.now();
  registry.applyModuleEpoch('transport',{generation:2,state:'SECURITY_REVOKED'});
  expect(performance.now()-start).toBeLessThan(50);
  expect(signal?.aborted).toBe(true);
  await expect(pending).rejects.toMatchObject({name:'AbortError'});
  expect(registry.resolve('doc.common.extra_attributes')).toEqual([]);
  await expect(registry.invoke(item!,async()=>true)).rejects.toThrow('Inactive module');
  registry.applyModuleEpoch('transport',{generation:3,state:'ACTIVE'});
  await expect(register('doc.sales_invoice.tabs')).rejects.toThrow('Inactive module');
});
