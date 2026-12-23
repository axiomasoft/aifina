import vue from '@vitejs/plugin-vue';
import jsx from '@vitejs/plugin-vue-jsx';
import ui from '@nuxt/ui/vite';
import tailwind from '@tailwindcss/vite';
import {tailwindLayerPreamble} from '@themeply/tailwind';
import {defineConfig} from 'vite';
import {writeFileSync} from 'node:fs';

const apiOrigin = process.env.AIFINA_API_ORIGIN?.trim();

export default defineConfig({
  base: '/',
  ...(apiOrigin ? {
    server: {
      proxy: {
        '/api': { target: apiOrigin, changeOrigin: false },
        '/mcp': { target: apiOrigin, changeOrigin: false },
      },
    },
  } : {}),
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
  }, {
    name: 'separate-boot-guard',
    transformIndexHtml: {
      order: 'post',
      handler(html, ctx) {
        const bootChunk = Object.values(ctx.bundle ?? {}).find(
          item => item.type === 'chunk' && item.isEntry && item.name === 'bootGuard',
        );
        const src = bootChunk ? `/${bootChunk.fileName}` : '/src/bootGuard.ts';
        const crossorigin = bootChunk ? ' crossorigin' : '';
        return html.replace(
          '<script type="module"',
          `<script type="module"${crossorigin} src="${src}"></script>\n    <script type="module"`,
        );
      },
    },
  }],
  build: {
    target: 'es2022',
    rollupOptions: {
      input: {
        app: 'index.html',
        bootGuard: 'src/bootGuard.ts',
        session: 'src/transport/session.ts',
        accounting: 'src/federation/FederatedAccountingSlot.ts',
      },
      preserveEntrySignatures: 'strict',
      output: { entryFileNames: chunk => ['accounting','session'].includes(chunk.name) ? '[name].js' : 'assets/[name]-[hash].js' },
    },
  },
});
