import {shallowReactive} from 'vue';
import {parsePrefixedUlid,validateUiSchemaCatalog,type UiSchemaV2} from '../transport/apiClient';
import {canonicalBody} from '../transport/canonicalBody';

const tiers=['first_party','verified','community'] as const;
export type Epoch={generation:number;state:'ACTIVE'|'PARKED'|'SECURITY_REVOKED'};
export type Contribution={
  moduleId:string; generation:number; extensionUlid:string; extensionSlug:string;
  trustTier:typeof tiers[number]; priority:number; targetSlot:string; when?:string;
  required?:boolean|undefined;
  schema:UiSchemaV2;
};
export type SlotPlacement={
  requestedSlot:string;
  resolvedSlot:string;
  fallbackUsed:boolean;
  fallbackPath:string|null;
};
const fallback='doc.common.extra_attributes';
export const FALLBACK_EXTRA_ATTRIBUTES_PATH='Инспектор → Дополнительные поля';
export const REQUIRED_SLOT_UNAVAILABLE='aifina.ui_plugin.required_slot_unavailable';
const slots=new Set([fallback,'nav.sidebar.after','nav.extensions.hub','doc.sales_invoice.header.right',
  'doc.sales_invoice.tabs','doc.sales_invoice.toolbar','doc.waybill.header.right','doc.waybill.tabs']);

function hasRequiredField(root:import('../transport/apiClient').UiNodeBase):boolean {
  const pending=[root];
  while(pending.length){
    const node=pending.pop()!;
    if((node as {required?:unknown}).required===true) return true;
    pending.push(...(node.children??[]));
  }
  return false;
}

export type Catalogue={
  epochs:(Epoch & {moduleId:string})[];
  contributions:{entry:Contribution;signature:string}[];
  conditions:string[];
};

export class ContributionRegistry {
  private entries=shallowReactive(new Map<string,Contribution>());
  private placements=shallowReactive(new Map<string,SlotPlacement>());
  private epochs=shallowReactive(new Map<string,Epoch>());
  private signals=new Map<string,AbortController>();
  constructor(private readonly aliases:ReadonlyMap<string,string>=new Map()) {}

  async load(catalogue:Catalogue,publicKey:string) {
    for(const epoch of catalogue.epochs)this.applyModuleEpoch(epoch.moduleId,epoch);
    const decode=(v:string)=>Uint8Array.from(atob(v),c=>c.charCodeAt(0));
    const host=await crypto.subtle.importKey('raw',decode(publicKey),'Ed25519',false,['verify']);
    return Promise.allSettled(catalogue.contributions.map(async ({entry,signature})=>
      this.register(entry,decode(signature),host)));
  }

  // Trust tier, conditions and schema come from the host's signed catalogue.
  async register(input:Contribution,signature:Uint8Array<ArrayBuffer>,hostKey:CryptoKey):Promise<SlotPlacement> {
    const body=canonicalBody(input);
    if(!await crypto.subtle.verify('Ed25519',hostKey,signature,new TextEncoder().encode(body)))
      throw Error('Invalid contribution signature');
    const c:Contribution=JSON.parse(body);
    if(!parsePrefixedUlid(c.extensionUlid).startsWith('ext_') || !c.moduleId || !c.extensionSlug ||
        !tiers.includes(c.trustTier) || /"(?:org_id|orgId|tenant_id|tenantId|xpath)":/i.test(body))
      throw Error('Invalid contribution');
    validateUiSchemaCatalog(c.schema);
    if(c.schema.schemaId==='ledger.manual_memo')throw Error('Reserved form');
    const pending=[c.schema.root as import('../transport/apiClient').UiNodeBase];
    let sections=0,controls=0;
    while(pending.length){
      const node=pending.pop()!;
      if(node.component==='AfSection')sections++;
      else if(node.component!=='AfPage')controls++;
      if(sections>9 || controls>128)throw Error('Contribution exceeds budget');
      pending.push(...(node.children??[]));
    }
    const requestedSlot=c.targetSlot;
    const slot=this.aliases.get(requestedSlot) ?? requestedSlot;
    if((slot==='nav.sidebar.after'||requestedSlot==='nav.sidebar.after') && c.trustTier!=='first_party')
      throw Error('aifina.ui_plugin.slot_forbidden');
    if(!slots.has(slot) && !slot.startsWith('doc.')) throw Error('Unknown slot');
    const fallbackUsed=!slots.has(slot);
    if(fallbackUsed && (c.required===true || hasRequiredField(c.schema.root as import('../transport/apiClient').UiNodeBase)))
      throw Error(REQUIRED_SLOT_UNAVAILABLE);
    const resolvedSlot=fallbackUsed?fallback:slot;
    c.targetSlot=resolvedSlot;
    if(!this.active(c)) throw Error('Inactive module');
    const placement:SlotPlacement={
      requestedSlot,
      resolvedSlot,
      fallbackUsed,
      fallbackPath:fallbackUsed?FALLBACK_EXTRA_ATTRIBUTES_PATH:null,
    };
    const key=this.key(c);
    this.entries.set(key,c);
    this.placements.set(key,placement);
    return placement;
  }
  describePlacement(c:Contribution):SlotPlacement|undefined {
    return this.placements.get(this.key(c));
  }
  private key(c:Contribution) {return c.extensionUlid+':'+c.targetSlot+':'+c.schema.schemaId;}
  toolbar(slot:string,conditions:ReadonlySet<string>) {
    const inline:Contribution[]=[],overflow:Contribution[]=[];
    for(const c of this.resolve(slot,conditions)){
      if(inline.some(item=>item.extensionUlid===c.extensionUlid))overflow.push(c);
      else inline.push(c);
    }
    return {inline,overflow};
  }
  active(c:Contribution) {
    const epoch=this.epochs.get(c.moduleId);
    return epoch?.state==='ACTIVE' && epoch.generation===c.generation;
  }
  isModuleActive(moduleId:string,expectedGeneration?:number):boolean {
    const epoch=this.epochs.get(moduleId);
    if(!epoch || epoch.state!=='ACTIVE')return false;
    return expectedGeneration===undefined || epoch.generation===expectedGeneration;
  }
  applyModuleEpoch(id:string,next:Epoch) {
    const prev=this.epochs.get(id);
    if(prev?.state==='SECURITY_REVOKED' || (prev && prev.generation>next.generation && next.state!=='SECURITY_REVOKED'))return;
    if(prev?.generation===next.generation && prev.state===next.state)return;
    this.epochs.set(id,{...next});
    this.signals.get(id)?.abort();
    this.signals.delete(id);
    for(const [key,c] of this.entries) if(c.moduleId===id) {
      this.entries.delete(key);
      this.placements.delete(key);
    }
    if(next.state==='ACTIVE') this.signals.set(id,new AbortController());
  }
  resolve(slot:string,conditions:ReadonlySet<string>=new Set()) {
    return [...this.entries.values()].filter(c=>c.targetSlot===slot && this.active(c) && (!c.when||conditions.has(c.when)))
      .sort((a,b)=>tiers.indexOf(a.trustTier)-tiers.indexOf(b.trustTier) ||
        a.priority-b.priority || a.extensionSlug.localeCompare(b.extensionSlug));
  }
  async invoke<T>(c:Contribution,action:(signal:AbortSignal)=>Promise<T>) {
    const signal=this.signals.get(c.moduleId)?.signal;
    if(!signal || !this.active(c) || this.entries.get(this.key(c))!==c) throw Error('Inactive module');
    const result=await action(signal);
    signal.throwIfAborted();
    return result;
  }
}
