<script setup lang="ts">
import {provide,computed,nextTick,onBeforeUnmount,onWatcherCleanup,ref,shallowRef,watch} from 'vue';
import {AfOwnerCockpitView} from '../cockpit/AfOwnerCockpitView';
import {DetailSplitDocWorkbench} from '../workbench/DetailSplitDocWorkbench';
import {PersonaProblem,readQueueRoute,writeQueueRoute,type Destination,type Page,type PersonaTransport} from './personaTransport';
import AfFormRenderer from '../ui-schema/AfFormRenderer.vue';
import AfHitlApprovalDrawer,{type Handoff} from '../renderers/AfHitlApprovalDrawer.vue';
import WormReversalWizard from '../workbench/WormReversalWizard.vue';
import TrialBalance from '../workbench/TrialBalance.vue';
import {mock_wave1,type SigningBridgePort,type SigningIntentEnvelope} from '../crypto/SigningBridgePort';
import {formatMoneyMinor} from '../money/wireMoney';
import ChatDrawer from '../ai-chat/ChatDrawer.vue';
import {UiDirectiveRegistry,registryKey,type Directive} from '../ui-schema/UiDirectiveRegistry';
import {ContributionRegistry,type Contribution,type Catalogue,type Epoch} from '../extensions/ContributionRegistry';

const roles=['owner','cfo','chief_accountant','primary_accountant','bank_treasury_operator',
  'hr_payroll','warehouse_marketplace','external_auditor','org_admin','instance_admin'] as const;
type PersonaId=typeof roles[number];
type Workspace=Page & {
  catalogue?:Catalogue; directives?:Directive[]; cancelledDirectiveIds?:string[]; toolbarSlot?:string;
  approvals?:Handoff[];signingIntent?:SigningIntentEnvelope;formSession?:string};
type Panel='inspector'|'chat'|'review'|'reverse'|'';
const props=defineProps<{api:PersonaTransport;signer?:SigningBridgePort|undefined;registry?:ContributionRegistry|undefined;orgId?:string|undefined;orgTitle?:string|undefined}>();
const emit=defineEmits<{signed:[signature:string];action:[command:string,id:string];change:[field:string,value:string|boolean];scopeChange:[scope:{orgId:string;orgTitle:string;role:string}];returnToCompanies:[]}>();
const choices=shallowRef<Destination[]>([]),active=shallowRef<Destination>(),page=shallowRef<Workspace>();
const chief=shallowRef<Page>(),entry=ref(''),panel=ref<Panel>(''),section=ref(''),error=ref('');
const domain=ref(''),busy=ref(false),reload=ref(0),reversed=ref(false),mismatch=ref(false);
const activeOrg=ref(props.orgId??''),activeOrgTitle=ref(props.orgTitle??''),attemptedRole=ref('');
const scopeSeq=ref(0),bookmarkOrg=ref('');
const initialRoute=readQueueRoute();
const queueFilter=ref(initialRoute.filter);
const unsupportedRoutes=shallowRef(new Set<string>());
const routeNotice=ref('');
const lastAttemptedRoute=ref('');
const form=ref<InstanceType<typeof AfFormRenderer>>();
const session=shallowRef<AbortController>();
const dialog=ref<HTMLDialogElement>(),signing=ref(false),signed=ref(false);
const schema=computed(()=>page.value?.screen.document.schemaJson);
const sections=computed(()=>active.value?.navSections?.slice(0,7)??[]);
const report=computed(()=>['reports','trial_balance'].includes(section.value));
const localRegistry=shallowRef(new ContributionRegistry());
const registry=computed(()=>props.registry??localRegistry.value);
const conditions=computed(()=>new Set(page.value?.catalogue?.conditions));
const plugins=computed(()=>registry.value.resolve('nav.extensions.hub',conditions.value));
const toolbar=computed(()=>registry.value.toolbar(page.value?.toolbarSlot??'',conditions.value));
const extra=computed(()=>registry.value.resolve('doc.common.extra_attributes',conditions.value));
const selected=shallowRef<Contribution>();
const tool=computed(()=>selected.value && registry.value.active(selected.value)?selected.value:undefined);
watch(page,async current=>{
  if(!current)return;
  if(current.catalogue && !props.registry) {
    const results=await localRegistry.value.load(current.catalogue,import.meta.env.VITE_CONTRIBUTION_PUBLIC_KEY)
      .catch(()=>null);
    if(page.value!==current)return;
    if(!results || results.some(r=>r.status==='rejected'))error.value='Некоторые расширения недоступны';
  }
  await nextTick();
  for(const d of current.directives??[]) {
    if(current!==page.value)return;
    if(!current.cancelledDirectiveIds?.includes(d.id)) {
      try {await form.value?.deliver(d);}
      catch {if(current===page.value)error.value='Не удалось подтвердить переход';}
    }
  }
});
const extension=computed(()=>plugins.value.find(c=>c.extensionUlid===domain.value));
const intent=computed(()=>page.value?.signingIntent);
const chat=ref<InstanceType<typeof ChatDrawer>>();
const targets=new UiDirectiveRegistry('workspace');
provide(registryKey,targets);
const vTarget=targets.bind;
const epoch=ref(0),lastDraft=ref('');
watch([section,domain],()=>{epoch.value++;},{flush:'sync'});
async function deliver(kind:string,target:string,id:string){
  if(kind==='ui.open_report'&&target==='studio.journal'){
    domain.value='';
    section.value='reports';
  }else if(kind==='ui.navigate'&&target===active.value?.screenKey){
    domain.value=section.value='';
  }else if(kind!=='ui.highlight_control'||target!=='doc.primary.post')return false;
  return targets.deliver({id,target,kind:'focus',formSession:targets.session});
}
let bridge:Promise<SigningBridgePort>|undefined;
function isAbort(e:unknown):boolean {
  return (e instanceof DOMException && e.name==='AbortError')
    || (e instanceof Error && e.name==='AbortError');
}
function isSchemaError(e:unknown):e is Error {
  return e instanceof Error && (
    e.message==='UNSUPPORTED_UI_SCHEMA_VERSION'
    || e.message==='UNALLOWED_PARENT'
    || e.message.startsWith('UNALLOWED_CHILD:')
    || e.message.startsWith('DUPLICATE_NODE_ID:')
    || e.message.startsWith('AXF_MAX_CONTAINER_DEPTH_EXCEEDED:')
  );
}
function matchesExpectedOrg(expected:string,result:Page):boolean {
  if(!expected)return true;
  if(result.orgId && result.orgId!==expected)return false;
  if(result.drafts && result.drafts.some(d=>d.orgId && d.orgId!==expected))return false;
  return true;
}
function problem(e:unknown) {
  if (isAbort(e)) return;
  if (isSchemaError(e)) {
    error.value = `Неподдерживаемая версия схемы экрана (${e.message}). Обновите клиент и повторите.`;
    return;
  }
  if (e instanceof PersonaProblem) {
    const ref = e.requestId ? ` · Код обращения: ${e.requestId}` : '';
    if (e.code === 'aifina.transport.unexpected_content_type') {
      error.value = `Ошибка подключения к службе (получен некорректный ответ вместо JSON). ${e.code}${ref}`;
      return;
    }
    error.value = `${e.message}${ref}`;
    return;
  }
  if (e instanceof TypeError) {
    error.value = 'Ошибка подключения к службе. Проверьте доступность сервера и повторите.';
    return;
  }
  error.value = 'Unable to open workspace';
}
function notifyScope(role=active.value?.role??attemptedRole.value) {
  emit('scopeChange',{orgId:activeOrg.value,orgTitle:activeOrgTitle.value,role});
}
function retry(){
  if(lastAttemptedRoute.value && unsupportedRoutes.value.has(lastAttemptedRoute.value)){
    const next=new Set(unsupportedRoutes.value);
    next.delete(lastAttemptedRoute.value);
    unsupportedRoutes.value=next;
    const dest=choices.value.find(d=>d.screenKey===lastAttemptedRoute.value);
    if(dest){void select(dest,true);return;}
  }
  reload.value++;
}
function backToQueue(){
  const fallback=choices.value.find(d=>d.role==='chief_accountant' && !unsupportedRoutes.value.has(d.screenKey));
  if(fallback){void select(fallback,true);return;}
  backToCompanies();
}
function backToCompanies(){
  reset(true);
  choices.value=[];
  emit('returnToCompanies');
}
function open(panelName:Panel){panel.value=panel.value===panelName?'':panelName;}
function reset(clearOrgState=false) {
  chat.value?.seal();
  epoch.value++;
  error.value=panel.value=section.value=domain.value=entry.value=routeNotice.value='';
  signed.value=reversed.value=mismatch.value=false;
  selected.value=undefined;
  localRegistry.value=new ContributionRegistry();
  dialog.value?.close();
  page.value=active.value=chief.value=undefined;
  if(clearOrgState){
    lastDraft.value='';
    bookmarkOrg.value='';
    attemptedRole.value='';
    queueFilter.value='';
  }
}
function rejectOrgMismatch(){
  reset(true);
  mismatch.value=true;
  error.value='Контекст компании не совпадает с выбранной областью. Документ не открыт.';
}
function bookmarkDoc(id:string){
  lastDraft.value=id;
  bookmarkOrg.value=activeOrg.value;
  if(routeNotice.value)return;
  writeQueueRoute({docId:id});
}
function updateFilter(filter:string){
  queueFilter.value=filter;
  writeQueueRoute({filter});
}
async function select(d:Destination,activate=true) {
  const signal=session.value?.signal;
  if(!signal || signal.aborted || (activate && busy.value) || !roles.includes(d.role as PersonaId))return;
  if(unsupportedRoutes.value.has(d.screenKey))return;
  const seq=++scopeSeq.value;
  const expectedOrg=activeOrg.value;
  lastAttemptedRoute.value=d.screenKey;
  reset(false);
  attemptedRole.value=d.role;
  notifyScope(d.role);
  busy.value=true;
  try {
    if(activate)await props.api.activate(d.role,signal);
    if(signal.aborted || seq!==scopeSeq.value || activeOrg.value!==expectedOrg)return;
    const reuseBookmark=d.role==='chief_accountant' && lastDraft.value && (!expectedOrg || bookmarkOrg.value===expectedOrg);
    const requestedDoc=reuseBookmark?lastDraft.value:'';
    const after=requestedDoc?'='+requestedDoc:'';
    const result=await props.api.screen(d.screenKey,after,signal);
    if(signal.aborted || seq!==scopeSeq.value || activeOrg.value!==expectedOrg)return;
    if(!matchesExpectedOrg(expectedOrg,result)){
      rejectOrgMismatch();
      return;
    }
    if(requestedDoc && result.drafts && !result.drafts.some(item=>item.id===requestedDoc)){
      routeNotice.value=`Документ ${requestedDoc} не найден в доступной очереди.`;
    }
    active.value=d;
    attemptedRole.value=d.role;
    page.value=result;
    if(d.role==='chief_accountant')chief.value=result;
    notifyScope(d.role);
  } catch(e){
    if(!signal.aborted && seq===scopeSeq.value){
      if(isSchemaError(e)){
        const next=new Set(unsupportedRoutes.value);
        next.add(d.screenKey);
        unsupportedRoutes.value=next;
      }
      problem(e);
    }
  }
  finally {if(!signal.aborted && seq===scopeSeq.value)busy.value=false;}
}
watch([()=>props.api,()=>props.orgId,reload],async ([api,orgId])=>{
  const controller=new AbortController();
  session.value=controller;
  onWatcherCleanup(()=>controller.abort());
  const seq=++scopeSeq.value;
  const nextOrg=orgId??'';
  const orgChanged=nextOrg!==activeOrg.value;
  activeOrg.value=nextOrg;
  activeOrgTitle.value=props.orgTitle??(orgChanged?'':activeOrgTitle.value);
  reset(orgChanged);
  if(orgChanged){
    unsupportedRoutes.value=new Set();
    writeQueueRoute({docId:'',filter:''});
  } else if(!lastDraft.value){
    const routeState=readQueueRoute();
    if(routeState.docId){
      lastDraft.value=routeState.docId;
      bookmarkOrg.value=nextOrg;
    }
    if(routeState.filter && !queueFilter.value){
      queueFilter.value=routeState.filter;
    }
  }
  choices.value=[];
  notifyScope('');
  busy.value=true;
  try {
    const nav=await api.shell(controller.signal);
    if(controller.signal.aborted || seq!==scopeSeq.value)return;
    if(nextOrg && nav.orgId && nav.orgId!==nextOrg){
      rejectOrgMismatch();
      return;
    }
    if(nav.orgId && !activeOrg.value)activeOrg.value=nav.orgId;
    if(nav.orgTitle)activeOrgTitle.value=nav.orgTitle;
    if(!bookmarkOrg.value && lastDraft.value && activeOrg.value)bookmarkOrg.value=activeOrg.value;
    choices.value=nav.destinations.filter(d=>roles.includes(d.role as PersonaId));
    notifyScope(nav.active?.role??'');
    if(nav.active)await select(nav.active,false);
  } catch(e){if(!controller.signal.aborted && seq===scopeSeq.value)problem(e);}
  finally {if(!controller.signal.aborted && seq===scopeSeq.value)busy.value=false;}
},{immediate:true});
watch(()=>props.orgTitle,title=>{
  if(title!==undefined)activeOrgTitle.value=title;
  notifyScope();
});
function onScopeChanged(event:Event){
  const detail=(event as CustomEvent<{orgId?:string}>).detail;
  if(detail?.orgId && activeOrg.value && detail.orgId===activeOrg.value)return;
  session.value?.abort();
  scopeSeq.value++;
  reset(true);
  choices.value=[];
  mismatch.value=true;
  busy.value=false;
  error.value='Компания изменена в другой вкладке. Вернитесь к списку компаний и повторите выбор.';
}
function ready(){if(!page.value && !mismatch.value)reload.value++;}
const workbenchApi=computed<PersonaTransport>(()=>{
  const api=props.api;
  const capture=()=>{
    const seq=scopeSeq.value;
    const org=activeOrg.value;
    const signal=session.value?.signal;
    return {seq,org,signal};
  };
  const stillCurrent=(c:{seq:number;org:string;signal:AbortSignal|undefined})=>
    !c.signal?.aborted && c.seq===scopeSeq.value && c.org===activeOrg.value;
  return {
    ...api,
    search:async q=>{
      const c=capture();
      const items=await api.search(q);
      if(!stillCurrent(c))throw new DOMException('Scope changed','AbortError');
      return items;
    },
    screen:async(key,after,signal)=>{
      const c=capture();
      const merged=signal && c.signal ? AbortSignal.any([signal,c.signal]) : (signal ?? c.signal);
      const result=await api.screen(key,after,merged);
      if(!stillCurrent(c))throw new DOMException('Scope changed','AbortError');
      if(!matchesExpectedOrg(c.org,result)){
        rejectOrgMismatch();
        throw await PersonaProblem.from(Response.json({code:'aifina.auth.org_mismatch'},{status:409}));
      }
      return result;
    },
    post:async draft=>{
      const current=page.value;
      const c=capture();
      const ack=await api.post(draft);
      if(stillCurrent(c) && page.value===current && ack.aggregateId===draft.id
        && /^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(ack.cmdReceiptId)
        && ack.journalEntryId) {entry.value=ack.journalEntryId;reversed.value=false;}
      return ack;
    },
  };
});
function navigate(name:string) {
  domain.value=panel.value='';
  section.value=name;
  if(name==='approvals')open('review');
  else void nextTick(()=>document.querySelector<HTMLElement>('[data-ui-element-id="'+CSS.escape(name)+'"]')?.focus());
}
function keys(e:KeyboardEvent) {
  if(e.isComposing || e.repeat || dialog.value?.open)return;
  if(e.altKey && e.code==='KeyP' && choices.value.length>1) {
    const current=choices.value.findIndex(d=>d.role===active.value?.role);
    void select(choices.value[(current+1)%choices.value.length]!);
  }
  else if(e.altKey && e.code==='KeyI')open('inspector');
  else if(e.altKey && e.code==='KeyA')open('chat');
  else if(e.shiftKey && e.code==='KeyR' && entry.value &&
    !(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement))open('reverse');
  else if(e.code==='Escape' && panel.value)panel.value='';
  else if(e.altKey && /^Digit[1-8]$/.test(e.code) && plugins.value.length)
    domain.value=plugins.value[Number(e.code.slice(-1))-1]?.extensionUlid??'';
  else return;
  e.preventDefault();
}
window.addEventListener('keydown',keys);
window.addEventListener('aifina:session-ready',ready);
window.addEventListener('aifina:scope-changed',onScopeChanged);
onBeforeUnmount(()=>{
  targets.dispose();
  window.removeEventListener('keydown',keys);
  window.removeEventListener('aifina:session-ready',ready);
  window.removeEventListener('aifina:scope-changed',onScopeChanged);
});
async function sign(){
  const envelope=intent.value;
  if(!envelope || signing.value || !dialog.value?.open)return;
  signing.value=true;
  try {
    const signer=props.signer ?? await (bridge??=mock_wave1(import.meta.env.VITE_SIGNING_PUBLIC_KEY));
    const [cert]=await signer.listCertificates();
    if(!cert || !dialog.value?.open || envelope!==intent.value)return;
    const signature=await signer.signIntent(envelope,cert.thumbprint);
    if(dialog.value?.open && envelope===intent.value){
      signed.value=true;
      emit('signed',signature);
      dialog.value.close();
    }
  } catch {error.value='Подпись отклонена. Проверьте код и срок запроса.';dialog.value?.close();}
  finally {signing.value=false;}
}
async function pluginAction(c:Contribution,cmd:string,id:string){
  try {await registry.value.invoke(c,async()=>emit('action',cmd,id));}
  catch {error.value='Расширение отключено';}
}
defineExpose({form,applyModuleEpoch:(id:string,epoch:Epoch)=>registry.value.applyModuleEpoch(id,epoch)});
</script>

<template>
  <section>
    <nav aria-label="Workspace">
      <button v-for="d in choices" v-target="d.screenKey" :key="d.role"
        :disabled="busy || unsupportedRoutes.has(d.screenKey)"
        :data-af-unsupported-route="unsupportedRoutes.has(d.screenKey) ? 'true' : undefined"
        :aria-pressed="active?.role===d.role"
        @click="select(d)">{{d.title}}</button>
      <select v-if="plugins.length" v-model="domain" aria-label="Домены">
        <option value="">Основной</option>
        <option v-for="c in plugins" :key="c.extensionUlid" :value="c.extensionUlid">{{c.extensionSlug}}</option>
      </select>
    </nav>
    <div v-if="error">
      <p role="alert">{{error}}</p>
      <button v-if="unsupportedRoutes.has(lastAttemptedRoute)" type="button" @click="backToQueue">Вернуться</button>
      <button v-if="mismatch" type="button" @click="backToCompanies">Вернуться к списку компаний</button>
      <button type="button" @click="retry">Повторить</button>
    </div>
    <p v-if="routeNotice" role="status">{{routeNotice}}</p>
    <div v-show="page" class="layout">
      <nav class="rail" aria-label="Разделы">
        <button v-for="name in sections" :key="name" :title="name" :aria-pressed="section===name"
          @click="navigate(name)">{{name}}</button>
      </nav>
      <div class="canvas">
        <button @click="open('inspector')">Инспектор</button>
        <button @click="open('chat')">AI Chat</button>
        <button @click="open('review')">Согласования</button>
        <button v-if="entry" @click="open('reverse')">Исправить документ</button>
        <span v-if="reversed" role="status">Сторно подтверждено</span>
        <button v-if="intent && !signed" @click="dialog?.showModal()">Сверить код</button>
        <dialog v-if="intent" ref="dialog">
          <h2>Тестовая подпись</h2>
          <p>{{intent.intent.documentId}} · {{formatMoneyMinor(intent.intent.amount)}}</p>
          <p>Код сверки <strong>{{intent.intent.sas}}</strong></p>
          <button :disabled="signing" @click="sign">Код совпадает</button>
          <button @click="dialog?.close()">Отмена</button>
        </dialog>
        <span v-if="signed" role="status">Тестовая подпись создана</span>
        <button v-for="item in toolbar.inline" :key="item.extensionUlid"
          @click="selected=item">{{item.schema.title}}</button>
        <details v-if="toolbar.overflow.length"><summary>Ещё ⋯</summary>
          <button v-for="item in toolbar.overflow" :key="item.schema.schemaId"
            @click="selected=item">{{item.schema.title}}</button>
        </details>
        <section v-if="tool">
          <button @click="selected=undefined">Закрыть расширение</button>
          <AfFormRenderer :key="tool.schema.schemaId" :schema="tool.schema" :form-session="tool.extensionUlid"
            @action="(cmd,id)=>tool && pluginAction(tool,cmd,id)"/>
        </section>
        <AfFormRenderer v-if="extension" :key="extension.extensionUlid" :schema="extension.schema"
          :form-session="extension.extensionUlid" @action="(cmd,id)=>extension && pluginAction(extension,cmd,id)"/>
        <div v-else-if="report" v-target="'studio.journal'"><TrialBalance/></div>
        <AfOwnerCockpitView v-else-if="page && active?.role==='owner'" :screen="page.screen"/>
        <AfFormRenderer v-else-if="page && schema && active?.role!=='chief_accountant'" ref="form"
          :key="page.formSession??schema.schemaId" :schema="schema" :bindings="page.screen.bindings"
          :row-height-px="active?.rowHeightPx" :form-session="page.formSession??schema.revisionId??schema.schemaId"
          @action="(cmd,id)=>emit('action',cmd,id)" @change="(field,v)=>emit('change',field,v)"/>
        <DetailSplitDocWorkbench v-if="chief" :page="chief" :api="workbenchApi" :org-id="activeOrg"
          :initial-filter="queueFilter" :on-filter-change="updateFilter"
          :active="active?.role==='chief_accountant' && !report && !extension"
          :bookmark="bookmarkDoc"/>
      </div>
      <div v-if="page && active" v-show="panel==='chat'" role="complementary" aria-label="chat" class="chat">
        <button @click="panel=''">Закрыть</button>
        <ChatDrawer ref="chat" :visible="panel==='chat'" :screen="active.screenKey" :epoch="epoch"
          :draft-id="active.role==='chief_accountant'?lastDraft:''" :org="activeOrg||page.drafts?.[0]?.orgId||''" :deliver="deliver"/>
        <slot name="chat"/>
      </div>
      <aside v-if="panel && panel!=='chat' && page" :aria-label="panel">
        <button @click="panel=''">Закрыть</button>
        <template v-if="panel==='inspector'"><h2>Инспектор</h2>{{schema?.title}}<slot name="inspector"/>
          <AfFormRenderer v-for="item in extra" :key="item.extensionUlid+item.schema.schemaId"
            :schema="item.schema" :form-session="item.extensionUlid" @action="(cmd,id)=>pluginAction(item,cmd,id)"/></template>
        <AfHitlApprovalDrawer v-else-if="panel==='review'" :queue="page.approvals??[]"/>
        <WormReversalWizard v-else-if="entry" :entry-id="entry" @close="panel=''"
          @reversed="entry='';reversed=true;panel=''"/>
      </aside>
    </div>
  </section>
</template>
<style scoped>
.layout {display:flex; gap:16px}
.canvas {flex:1; min-width:0}
.rail {width:220px}
.rail button {display:block; text-align:left; width:100%; overflow:hidden; text-overflow:ellipsis}
aside,.chat {width:min(360px,34%); padding:12px; background:var(--af-brand-surface)}
dialog {margin:auto; padding:24px; color:inherit; background:var(--af-brand-surface)}
@media(max-width:1366px){.rail {width:56px}}
</style>
