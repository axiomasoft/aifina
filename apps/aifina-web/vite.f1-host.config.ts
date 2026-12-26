import { gzipSync } from 'node:zlib';
import { defineConfig } from 'vite';

const FORBIDDEN_MODULES = [
  '/pinia/',
  '/vue-router/',
  '/@tanstack/vue-query/',
  '/@nuxt/ui/',
  '/@themeply/',
  '/FederatedAccountingSlot.ts',
  '/main.ts',
];

const FORBIDDEN_CODE_PATTERNS = [
  /\bcreateApp\s*\(/,
  /\bcreatePinia\s*\(/,
  /\bcreateRouter\s*\(/,
  /\bgetSiblingToken\b/,
  /\bdispatchCommand\b/,
  /\bVueQueryPlugin\b/,
  /\bthemeplyPlugin\b/,
];

export default defineConfig({
  build: {
    target: 'es2022',
    outDir: 'dist-f1-host',
    emptyOutDir: true,
    minify: 'esbuild',
    lib: {
      entry: 'src/federation/f1HostExport.ts',
      formats: ['es'],
      fileName: () => 'aifina-f1-host-view.js',
    },
    rollupOptions: {
      external: ['vue'],
      output: {
        inlineDynamicImports: true,
      },
    },
  },
  plugins: [
    {
      name: 'f1-host-dependency-gate',
      generateBundle(_, bundle) {
        const chunks = Object.values(bundle).filter((item) => item.type === 'chunk');
        const assets = Object.values(bundle).filter((item) => item.type === 'asset');
        if (assets.some((a) => a.fileName.endsWith('.css'))) {
          this.error('F1 host export must not emit global CSS assets');
        }
        const manifestChunks: Array<{
          fileName: string;
          bytes: number;
          gzipBytes: number;
          imports: string[];
          dynamicImports: string[];
          modules: string[];
        }> = [];

        for (const chunk of chunks) {
          const nonVueImports = chunk.imports.filter((imp) => imp !== 'vue');
          if (nonVueImports.length > 0) {
            this.error(`F1 host export has forbidden external imports: ${nonVueImports.join(', ')}`);
          }
          if (chunk.dynamicImports.length > 0) {
            this.error(`F1 host export has unexpected dynamic imports: ${chunk.dynamicImports.join(', ')}`);
          }
          const modules = Object.keys(chunk.modules);
          for (const mod of modules) {
            if (mod.endsWith('.css')) {
              this.error(`F1 host export includes CSS module: ${mod}`);
            }
            if (FORBIDDEN_MODULES.some((pattern) => mod.includes(pattern))) {
              this.error(`F1 host export includes forbidden shell module: ${mod}`);
            }
            if (mod.includes('node_modules') && !mod.includes('/canonicalize/')) {
              this.error(`F1 host export bundles unexpected node_modules package: ${mod}`);
            }
          }
          for (const pattern of FORBIDDEN_CODE_PATTERNS) {
            if (pattern.test(chunk.code)) {
              this.error(`F1 host export contains forbidden symbol matching ${pattern}`);
            }
          }
          const gzipBytes = gzipSync(chunk.code).length;
          manifestChunks.push({
            fileName: chunk.fileName,
            bytes: chunk.code.length,
            gzipBytes,
            imports: chunk.imports,
            dynamicImports: chunk.dynamicImports,
            modules: modules.map((m) => m.replace(/^.*\/apps\/aifina-web\//, '')),
          });
          console.log('F1 host export gzip bytes', gzipBytes);
        }

        this.emitFile({
          type: 'asset',
          fileName: 'manifest.json',
          source: JSON.stringify(
            {
              contract: 'f1.host.component',
              adapterVersion: 'v1',
              manifestSchemaVersion: '2.0',
              uiSchemaVersion: 'aifina.ui/v2',
              transportVersion: 'v1',
              external: ['vue'],
              chunks: manifestChunks,
            },
            null,
            2,
          ),
        });
      },
    },
  ],
});
