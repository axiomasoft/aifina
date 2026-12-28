<script setup lang="ts">
import {computed} from 'vue';
import {isExpiredAt} from '../shell/accessGuard';
import type {ContributionRegistry} from './ContributionRegistry';

const props = defineProps<{
  moduleId: string;
  objectKey?: string | undefined;
  recordId?: string | undefined;
  reportKey?: string | undefined;
  registry: ContributionRegistry;
  requiredAbility?: string | undefined;
  grantedAbilities?: ReadonlySet<string> | undefined;
  validToSecs?: number | null | undefined;
  nowSecs?: number | undefined;
}>();

const allowed = computed(() => {
  if (!props.registry.isModuleActive(props.moduleId)) return false;
  if (props.validToSecs !== undefined && props.validToSecs !== null) {
    const now = props.nowSecs ?? Math.floor(Date.now() / 1000);
    if (isExpiredAt(props.validToSecs, now)) return false;
  }
  if (props.requiredAbility && props.grantedAbilities) {
    return props.grantedAbilities.has(props.requiredAbility);
  }
  return true;
});
</script>

<template>
  <div v-if="!allowed" class="af-sdk-denied" role="alert">
    Module extension is inactive or access is denied.
  </div>
  <div v-else class="af-sdk-host" :data-module="moduleId" :data-object="objectKey" :data-record="recordId" :data-report="reportKey">
    <slot />
  </div>
</template>
