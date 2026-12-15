<script setup lang="ts">
import {computed} from 'vue';
import {AfWebViewSlot} from './AfWebViewSlot';
import type {UiNodeBase} from '../transport/apiClient';
const props=defineProps<{node:UiNodeBase; proxyOrigin?:string; revoked?:boolean}>();
const proxy=computed(()=>{
  const origin:string=props.proxyOrigin ?? import.meta.env.VITE_STUDIO_SANDBOX_ORIGIN;
  if(origin && URL.canParse(origin) && new URL(origin).hostname.endsWith('.aifinausercontent.ru')) return origin;
  return undefined;
});
</script>

<template>
  <AfWebViewSlot v-if="!revoked" :node="node" :proxy-origin="proxy"/>
</template>
