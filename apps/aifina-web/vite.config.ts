import vue from '@vitejs/plugin-vue';
import jsx from '@vitejs/plugin-vue-jsx';
import ui from '@nuxt/ui/vite';
import tailwind from '@tailwindcss/vite';
import {tailwindLayerPreamble} from '@themeply/tailwind';
import {defineConfig} from 'vite';
import {writeFileSync} from 'node:fs';

export default defineConfig({
  plugins: [vue(), jsx(), tailwind(), ui({
    colorMode: false, experimental: {componentDetection: true}, dts: false,
  }), {
    name: 'atelier-layers',
    enforce: 'pre',
    transform(code, id) {
      if (id.endsWith('/src/style.css')) return tailwindLayerPreamble() + '\n' + code;
    },
  }, {
    name: 'bundle-inventory',
    writeBundle(_, bundle) {
      const inventory = Object.values(bundle).flatMap(file => file.type === 'chunk'
        ? [[file.fileName, Object.keys(file.modules)]] : []);
      writeFileSync('node_modules/.bundle.json', JSON.stringify(Object.fromEntries(inventory)));
    },
  }],
  build: {
    target: 'es2022',
    rollupOptions: {
      input: { app: 'index.html', session: 'src/transport/session.ts', accounting: 'src/federation/FederatedAccountingSlot.ts' },
      preserveEntrySignatures: 'strict',
      output: { entryFileNames: chunk => ['accounting','session'].includes(chunk.name) ? '[name].js' : 'assets/[name]-[hash].js' },
    },
  },
});
