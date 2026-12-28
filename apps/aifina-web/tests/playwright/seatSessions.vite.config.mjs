import vue from '@vitejs/plugin-vue';
import vueJsx from '@vitejs/plugin-vue-jsx';
import {defineConfig} from 'vite';
import {join} from 'node:path';

export default defineConfig({
  logLevel: 'silent',
  plugins: [vue(), vueJsx()],
  define: {'process.env.NODE_ENV': JSON.stringify('production')},
  build: {
    outDir: join(process.cwd(), 'node_modules/.s07b-pw'),
    emptyOutDir: true,
    lib: {
      entry: join(process.cwd(), 'tests/playwright/seatSessionsEntry.ts'),
      name: 'S07bPanel',
      formats: ['iife'],
      fileName: () => 's07b-panel.iife.js',
    },
    minify: false,
  },
});
