// @vitest-environment happy-dom
import {createApp,h,nextTick} from 'vue';
import {expect,it} from 'vitest';
import {
  ContributionRegistry,
  FALLBACK_EXTRA_ATTRIBUTES_PATH,
  REQUIRED_SLOT_UNAVAILABLE,
  type Contribution,
} from './ContributionRegistry';
import {parsePrefixedUlid} from '../transport/apiClient';
import {canonicalBody} from '../transport/canonicalBody';
import AfFormRenderer from '../ui-schema/AfFormRenderer.vue';

async function sign(keys:CryptoKeyPair,c:Contribution){
  const sig=await crypto.subtle.sign('Ed25519',keys.privateKey,new TextEncoder().encode(canonicalBody(c)));
  return new Uint8Array(sig);
}

it('rejects unauthorized slots and fences resolution, new actions, pending work and stale registration',async()=>{
  const registry=new ContributionRegistry(new Map([['doc.alias','nav.sidebar.after']]));
  const keys=await crypto.subtle.generateKey('Ed25519',true,['sign','verify']) as CryptoKeyPair;
  const register=async (targetSlot:string)=>{
    const c:Contribution={moduleId:'transport',generation:1,extensionUlid:'ext_00000000000000000000000001',
      extensionSlug:'pubhub.vendor.transport',trustTier:'verified',priority:1,targetSlot,
      schema:{schemaVersion:'aifina.ui/v2',revisionId:parsePrefixedUlid('cst_00000000000000000000000001'),
        schemaId:'route',entityRef:'route',brandOklch:['0','0','0'],title:'Route',root:{id:'page',component:'AfPage'}}};
    const signature=await sign(keys,c);
    await registry.register(c,signature,keys.publicKey);
  };
  registry.applyModuleEpoch('transport',{generation:1,state:'ACTIVE'});
  for(const slot of ['nav.sidebar.after','doc.alias'])
    await expect(register(slot)).rejects.toThrow('aifina.ui_plugin.slot_forbidden');
  await register('doc.removed');
  const [item]=registry.resolve('doc.common.extra_attributes');
  expect(item?.extensionSlug).toBe('pubhub.vendor.transport');
  expect(registry.describePlacement(item!)).toEqual({
    requestedSlot:'doc.removed',
    resolvedSlot:'doc.common.extra_attributes',
    fallbackUsed:true,
    fallbackPath:FALLBACK_EXTRA_ATTRIBUTES_PATH,
  });
  let signal:AbortSignal|undefined;
  const pending=registry.invoke(item!,async s=>{signal=s;return 'late';});
  const start=performance.now();
  registry.applyModuleEpoch('transport',{generation:2,state:'SECURITY_REVOKED'});
  expect(performance.now()-start).toBeLessThan(50);
  expect(signal?.aborted).toBe(true);
  await expect(pending).rejects.toMatchObject({name:'AbortError'});
  expect(registry.resolve('doc.common.extra_attributes')).toEqual([]);
  expect(registry.describePlacement(item!)).toBeUndefined();
  await expect(registry.invoke(item!,async()=>true)).rejects.toThrow('Inactive module');
  registry.applyModuleEpoch('transport',{generation:3,state:'ACTIVE'});
  await expect(register('doc.sales_invoice.tabs')).rejects.toThrow('Inactive module');
});

it('blocks required curator field in unknown doc.* slot, allows optional fallback with explicit path, upgrades and revokes without losing host entries',async()=>{
  const registry=new ContributionRegistry();
  const keys=await crypto.subtle.generateKey('Ed25519',true,['sign','verify']) as CryptoKeyPair;
  registry.applyModuleEpoch('host_project',{generation:1,state:'ACTIVE'});
  registry.applyModuleEpoch('curator_mod',{generation:1,state:'ACTIVE'});

  const hostEntry:Contribution={
    moduleId:'host_project',generation:1,extensionUlid:'ext_00000000000000000000000010',
    extensionSlug:'pubhub.host.project',trustTier:'first_party',priority:1,
    targetSlot:'doc.common.extra_attributes',
    schema:{schemaVersion:'aifina.ui/v2',revisionId:parsePrefixedUlid('cst_00000000000000000000000010'),
      schemaId:'host_meta',entityRef:'doc.order',brandOklch:['0','0','0'],title:'Проект',
      root:{id:'host_page',component:'AfPage'}},
  };
  await registry.register(hostEntry,await sign(keys,hostEntry),keys.publicKey);

  const makeCurator=(generation:number,fieldRequired:boolean,topRequired=false):Contribution=>({
    moduleId:'curator_mod',generation,extensionUlid:'ext_00000000000000000000000020',
    extensionSlug:'pubhub.vendor.curator',trustTier:'verified',priority:2,
    targetSlot:'doc.unknown_order.header.right',
    ...(topRequired?{required:true}:{}),
    schema:{
      schemaVersion:'aifina.ui/v2',
      revisionId:parsePrefixedUlid(`cst_0000000000000000000000002${generation}`),
      schemaId:'curator_ext',entityRef:'doc.order',brandOklch:['0','0','0'],title:'Куратор',
      root:{
        id:'curator_page',component:'AfPage',
        children:[{
          id:'curator_section',component:'AfSection',title:'Куратор',
          children:[{
            id:'curator_field',component:'AfField',bind:'/curator',label:'Куратор',
            fieldKind:'text',...(fieldRequired?{required:true}:{}),
          } as import('../transport/apiClient').UiNodeBase],
        }],
      },
    },
  });

  // 1. Required curator field in unknown doc.* slot blocks publication (both top-level and field-level flags).
  const reqField=makeCurator(1,true,false);
  await expect(registry.register(reqField,await sign(keys,reqField),keys.publicKey))
    .rejects.toThrow(REQUIRED_SLOT_UNAVAILABLE);
  const reqTop=makeCurator(1,false,true);
  await expect(registry.register(reqTop,await sign(keys,reqTop),keys.publicKey))
    .rejects.toThrow(REQUIRED_SLOT_UNAVAILABLE);
  // Host project stays untouched after blocked publication.
  expect(registry.resolve('doc.common.extra_attributes').map(c=>c.extensionSlug))
    .toEqual(['pubhub.host.project']);

  // 2. Optional curator field moves to fallback slot with explicit Inspector path.
  const optV1=makeCurator(1,false,false);
  const placedV1=await registry.register(optV1,await sign(keys,optV1),keys.publicKey);
  expect(placedV1).toEqual({
    requestedSlot:'doc.unknown_order.header.right',
    resolvedSlot:'doc.common.extra_attributes',
    fallbackUsed:true,
    fallbackPath:'Инспектор → Дополнительные поля',
  });
  const resolvedV1=registry.resolve('doc.common.extra_attributes')
    .find(c=>c.extensionSlug==='pubhub.vendor.curator');
  expect(resolvedV1?.targetSlot).toBe('doc.common.extra_attributes');
  expect(registry.describePlacement(resolvedV1!)).toEqual(placedV1);

  // 3. Upgrade module to generation 2, open and re-read value in Vue DOM.
  registry.applyModuleEpoch('curator_mod',{generation:2,state:'ACTIVE'});
  expect(registry.resolve('doc.common.extra_attributes').map(c=>c.extensionSlug))
    .toEqual(['pubhub.host.project']);
  const optV2=makeCurator(2,false,false);
  const placedV2=await registry.register(optV2,await sign(keys,optV2),keys.publicKey);
  expect(placedV2.fallbackPath).toBe('Инспектор → Дополнительные поля');
  const resolvedV2=registry.resolve('doc.common.extra_attributes')
    .find(c=>c.extensionSlug==='pubhub.vendor.curator')!;

  const mountCurator=async (value:string)=>{
    const el=document.createElement('div');
    document.body.appendChild(el);
    const app=createApp({
      render:()=>h(AfFormRenderer,{
        schema:resolvedV2.schema,
        formSession:resolvedV2.extensionUlid,
        bindings:{curator_field:{value}},
      }),
    });
    app.mount(el);
    await nextTick();
    return {
      el,
      close:()=>{app.unmount();el.remove();},
    };
  };

  const first=await mountCurator('Иванов И.И.');
  const input=first.el.querySelector('input');
  expect(first.el.textContent).toContain('Куратор');
  expect(input?.value).toBe('Иванов И.И.');
  first.close();

  // Re-open and re-read the persisted value from the active contribution.
  const reopened=await mountCurator('Иванов И.И.');
  expect(reopened.el.querySelector('input')?.value).toBe('Иванов И.И.');
  reopened.close();

  // 4. Revoke module -> curator action closed, placement cleared, host project preserved.
  registry.applyModuleEpoch('curator_mod',{generation:3,state:'SECURITY_REVOKED'});
  await expect(registry.invoke(resolvedV2,async()=>'ok')).rejects.toThrow('Inactive module');
  expect(registry.describePlacement(resolvedV2)).toBeUndefined();
  expect(registry.resolve('doc.common.extra_attributes').map(c=>c.extensionSlug))
    .toEqual(['pubhub.host.project']);
});
