import {createApp} from 'vue';
import {createPinia} from 'pinia';
import {createRouter, createWebHistory, RouterView} from 'vue-router';
import {VueQueryPlugin} from '@tanstack/vue-query';
import ui from '@nuxt/ui/vue-plugin';
import {themeplyPlugin} from '@themeply/vue';
import AuthCallbackView from './shell/AuthCallbackView.vue';
import AuthEntryGate from './shell/AuthEntryGate.vue';
import './style.css';

const router = createRouter({
  history: createWebHistory(),
  routes: [
    {path: '/auth/callback', component: AuthCallbackView},
    {path: '/:pathMatch(.*)*', component: AuthEntryGate},
  ],
});
createApp(RouterView).use(router).use(createPinia()).use(VueQueryPlugin,{queryClientConfig:{defaultOptions:{queries:{gcTime:180_000}}}})
  .use(themeplyPlugin, {storageKey:null}).use(ui).mount('#root');
document.getElementById('root')?.setAttribute('data-af-mounted', '1');
window.dispatchEvent(new Event('aifina:app-mounted'));
