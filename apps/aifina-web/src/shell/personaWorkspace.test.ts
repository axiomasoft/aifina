// @vitest-environment happy-dom
import {createApp,nextTick} from 'vue';
import {expect,it,vi} from 'vitest';
import AfPersonaShell from './AfPersonaShell.vue';
import {parsePrefixedUlid,type UiSchemaV2} from '../transport/apiClient';
import type {PersonaTransport} from './personaTransport';
import {ContributionRegistry,type Contribution} from '../extensions/ContributionRegistry';
import {canonicalBody} from '../transport/canonicalBody';

const roles=['owner','chief_accountant','primary_accountant','cfo','bank_treasury_operator',
  'hr_payroll','warehouse_marketplace','external_auditor','org_admin','instance_admin'];
const destinations=roles.map(role=>({role,title:role,screenKey:role,navSections:['one','two','three','four']}));
const schemaJson:UiSchemaV2={schemaId:'detail',schemaVersion:'aifina.ui/v2',entityRef:'doc',
  revisionId:parsePrefixedUlid('cst_00000000000000000000000001'),title:'Текущая форма',
  brandOklch:['0','0','0'],root:{component:'AfPage',id:'page'}};
const amount={minor:'1050',currency:'RUB'};
const workspace={
  screen:{document:{schemaJson},bindings:{}},
  approvals:[{requestState:'pending',arguments:{cost_account:'services'},bucket:'urgent',journal:{private:'internal'},
    proposal:{targetId:'doc_00000000000000000000000001',preview:{before:amount,after:{minor:'3000',currency:'RUB'}}}}],
  signingIntent:{intent:{amount,documentId:'doc_00000000000000000000000001',sas:'0042',issuedAt:1,expiresAt:121},signature:'test'},
};
const api:PersonaTransport={
  shell:async()=>({active:destinations[2]!,destinations}),activate:async()=>{},screen:async()=>workspace,
  search:async()=>[],post:async()=>{throw Error('Unexpected posting');},
};
it('selects only assigned roles, presents a human approval and isolates the SAS dialog',async()=>{
  const host=document.createElement('div');
  document.body.append(host);
  const signIntent=vi.fn().mockResolvedValue('signature');
  const signer={signIntent,listCertificates:async()=>[{thumbprint:'cert'}]};
  const app=createApp(AfPersonaShell,{api,signer});
  const fetch=vi.fn<typeof globalThis.fetch>().mockResolvedValue(Response.json({result:{resultType:'completed'}}));
  vi.stubGlobal('fetch',fetch);
  app.mount(host);
  const click=async (label:string)=>{
    [...host.querySelectorAll('button')].find(el=>el.textContent===label)!.click();
    await nextTick();
  };
  try {
    await vi.waitFor(()=>expect(host.querySelectorAll('.rail button')).toHaveLength(4));
    expect([...host.querySelectorAll('[aria-label=Workspace] button')].map(b=>b.textContent)).toEqual(roles);
    await click('Согласования');
    expect(host.querySelector('aside')?.textContent).toContain('Было · 10,50 RUB');
    expect(host.querySelector('aside')?.textContent).toContain('Станет · 30,00 RUB');
    expect(host.querySelector('aside')?.textContent).not.toContain('internal');
    expect(host.querySelector('pre,textarea')).toBeNull();
    await click('Подтвердить');
    await vi.waitFor(()=>expect(host.querySelector('output')?.textContent).toBe('Подтверждено'));
    expect(fetch.mock.calls[0]?.[0]).toBe('/mcp/v1');
    expect(fetch.mock.calls[0]?.[1]?.body).toContain('"confirmation":{"action":"approve","requestState":"pending"}');
    await click('Сверить код');
    expect(host.querySelectorAll('dialog[open]')).toHaveLength(1);
    expect(host.querySelector('dialog strong')?.textContent).toBe('0042');
    expect(signIntent).not.toHaveBeenCalled();
    await click('Код совпадает');
    await vi.waitFor(()=>expect(signIntent).toHaveBeenCalledOnce());
    expect(host.querySelector('dialog[open]')).toBeNull();
  } finally {app.unmount();host.remove();vi.unstubAllGlobals();}
});

it('removes open domain, toolbar, inspector and sandbox slots on a single module epoch',async()=>{
  const keys=await crypto.subtle.generateKey('Ed25519',true,['sign','verify']) as CryptoKeyPair;
  const registry=new ContributionRegistry();
  registry.applyModuleEpoch('inventory',{generation:1,state:'ACTIVE'});
  for(const slot of ['nav.extensions.hub','doc.sales_invoice.toolbar','doc.common.extra_attributes']) {
    const c:Contribution={moduleId:'inventory',generation:1,extensionUlid:'ext_00000000000000000000000001',
      extensionSlug:'pubhub.vendor.inventory',trustTier:'verified',priority:1,targetSlot:slot,
      schema:{...schemaJson,title:'Логистика',root:{component:'AfPage',id:'inv',
        children:[{component:'AfWebViewSlot',id:'map'}]}}};
    const signature=await crypto.subtle.sign('Ed25519',keys.privateKey,new TextEncoder().encode(canonicalBody(c)));
    await registry.register(c,new Uint8Array(signature),keys.publicKey);
  }
  const host=document.createElement('div');
  document.body.append(host);
  const app=createApp(AfPersonaShell,{registry,api:{...api,screen:async()=>({...workspace,toolbarSlot:'doc.sales_invoice.toolbar'})}});
  app.mount(host);
  try {
    await vi.waitFor(()=>expect(host.querySelector('.rail')).toBeTruthy());
    window.dispatchEvent(new KeyboardEvent('keydown',{altKey:true,code:'Digit1'}));
    window.dispatchEvent(new KeyboardEvent('keydown',{altKey:true,code:'KeyI'}));
    await nextTick();
    expect(host.querySelectorAll('[data-af-component=AfWebViewSlot]')).toHaveLength(2);
    expect(host.querySelector('select')).toBeTruthy();
    expect(host.querySelector('.canvas > button:last-of-type')?.textContent).toBe('Логистика');
    const start=performance.now();
    registry.applyModuleEpoch('inventory',{generation:2,state:'SECURITY_REVOKED'});
    await nextTick();
    expect(performance.now()-start).toBeLessThan(50);
    expect(host.querySelector('[data-af-component=AfWebViewSlot],select')).toBeNull();
    expect(host.textContent).not.toContain('Логистика');
    expect(host.textContent).toContain('Текущая форма');
  } finally {app.unmount();host.remove();}
});
