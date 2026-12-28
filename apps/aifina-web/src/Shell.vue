<script setup lang="ts">
import {computed, ref, onUnmounted, watch, watchEffect} from 'vue';
import {useTheme} from '@themeply/vue';
import {App, type AppBrandContext} from './App';
import type {PersonaTransport} from './shell/personaTransport';
import {resetBrandTokens} from './theme/applyBrandTokens';
import type {SdkWsEpochEvent, useSdkExtensions} from './extensions/useSdkExtensions';

const props=defineProps<{
  orgId?:string|undefined;
  actorId?:string|undefined;
  orgTitle?:string|undefined;
  personaApi?:PersonaTransport|undefined;
  brandContext?:AppBrandContext|undefined;
  showCompanySwitch?:boolean|undefined;
  sdkExtensions?:ReturnType<typeof useSdkExtensions>|undefined;
}>();
const emit=defineEmits<{returnToCompanies:[]}>();

const theme = useTheme();
watchEffect(() => resetBrandTokens(theme.isDark.value ? 'dark' : 'light', document.documentElement.style));
const expired = ref(false);
const scopeEpoch = ref(0);
const scopeNotice = ref('');
const activeOrgId = ref(props.orgId ?? props.brandContext?.orgId ?? '');
const activeOrgTitle = ref(props.orgTitle ?? '');
const activeRole = ref('');
const scopeLabel = computed(() => activeOrgTitle.value || activeOrgId.value);

watch(() => [props.orgId ?? props.brandContext?.orgId ?? '', props.orgTitle ?? ''] as const, ([nextId, nextTitle]) => {
  if (nextId !== activeOrgId.value) {
    scopeEpoch.value++;
    activeRole.value = '';
    scopeNotice.value = '';
  }
  activeOrgId.value = nextId;
  activeOrgTitle.value = nextTitle;
});

function onScopeChange(next:{orgId:string;orgTitle:string;role:string}) {
  if (next.orgId) activeOrgId.value = next.orgId;
  if (next.orgTitle) activeOrgTitle.value = next.orgTitle;
  activeRole.value = next.role;
}
function onScopeChanged(event:Event) {
  const detail = (event as CustomEvent<{orgId?:string}>).detail;
  if (detail?.orgId && activeOrgId.value && detail.orgId === activeOrgId.value) return;
  scopeEpoch.value++;
  activeRole.value = '';
  activeOrgId.value = '';
  activeOrgTitle.value = '';
  scopeNotice.value = 'Компания изменена в другой вкладке. Вернитесь к списку компаний для повторного выбора.';
}
function returnToCompanies() {
  scopeEpoch.value++;
  scopeNotice.value = '';
  activeRole.value = '';
  emit('returnToCompanies');
}
function expire() { expired.value = true; }
function resume() {
  expired.value = false;
}
function onSdkModuleEpoch(event:Event) {
  const detail = (event as CustomEvent<SdkWsEpochEvent>).detail;
  if (detail && props.sdkExtensions) {
    props.sdkExtensions.handleWsEvent(detail);
  }
}
window.addEventListener('aifina:session-expired', expire);
window.addEventListener('aifina:session-ready', resume);
window.addEventListener('aifina:scope-changed', onScopeChanged);
window.addEventListener('aifina:sdk-module-epoch', onSdkModuleEpoch);
onUnmounted(() => {
  window.removeEventListener('aifina:session-expired', expire);
  window.removeEventListener('aifina:session-ready', resume);
  window.removeEventListener('aifina:scope-changed', onScopeChanged);
  window.removeEventListener('aifina:sdk-module-epoch', onSdkModuleEpoch);
});
</script>

<template>
  <header>
    <strong>AiFina</strong>
    <span v-if="scopeLabel" class="af-scope-org" :data-af-scope-org="activeOrgId">{{scopeLabel}}</span>
    <span v-if="activeRole" class="af-scope-role" :data-af-scope-role="activeRole">{{activeRole}}</span>
    <nav v-if="sdkExtensions?.visibleNavItems.value.length" class="af-sdk-nav" aria-label="Extensions">
      <a
        v-for="item in sdkExtensions.visibleNavItems.value"
        :key="item.moduleId + ':' + item.itemId"
        :href="item.routePath"
        :data-sdk-module="item.moduleId"
      >{{item.label}}</a>
    </nav>
    <button v-if="showCompanySwitch" type="button" @click="returnToCompanies">Сменить компанию</button>
    <UButton variant="outline" @click="theme.toggle()">Сменить тему</UButton>
  </header>
  <p v-if="expired" role="alert">Сессия истекла. Войдите снова. Локальный черновик остаётся на этой странице (не сохранён на сервере).</p>
  <div v-if="scopeNotice" role="alert">
    <p>{{scopeNotice}}</p>
    <button type="button" @click="returnToCompanies">Вернуться к списку компаний</button>
  </div>
  <App v-else :key="scopeEpoch + ':' + (activeOrgId || '') + ':' + (actorId || '')"
    :persona-api="personaApi" :brand-context="brandContext"
    :org-id="activeOrgId" :actor-id="actorId" :org-title="activeOrgTitle"
    :on-scope-change="onScopeChange" :on-return-to-companies="returnToCompanies" />
</template>
