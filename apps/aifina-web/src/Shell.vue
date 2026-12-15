<script setup lang="ts">
import {ref, onUnmounted, watchEffect} from 'vue';
import {useTheme} from '@themeply/vue';
import {App} from './App';
import {resetBrandTokens} from './theme/applyBrandTokens';

const theme = useTheme();
watchEffect(() => resetBrandTokens(theme.isDark.value ? 'dark' : 'light', document.documentElement.style));
const expired = ref(false);
function expire() { expired.value = true; }
function resume() {
  expired.value = false;
}
window.addEventListener('aifina:session-expired', expire);
window.addEventListener('aifina:session-ready', resume);
onUnmounted(() => {
  window.removeEventListener('aifina:session-expired', expire);
  window.removeEventListener('aifina:session-ready', resume);
});
</script>

<template>
  <header>
    <strong>AiFina</strong>
    <UButton variant="outline" @click="theme.toggle()">Сменить тему</UButton>
  </header>
  <p v-if="expired" role="alert">Сессия истекла. Войдите снова. Черновик сохранён на этой странице.</p>
  <App />
</template>
