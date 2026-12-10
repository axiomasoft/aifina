import {brotliCompressSync} from 'node:zlib';
import {defineConfig} from 'vite';
export default defineConfig({
  build: { target: 'es2022', outDir: 'dist-embed', emptyOutDir: true, minify: 'esbuild',
    lib: {entry: 'src/embed/dealInvoices.ts', formats: ['es'], fileName: () => 'aifina-deal-invoices.js'} },
  plugins: [{ name: 'brotli-embed', generateBundle(_, bundle) {
    for (const file of Object.values(bundle)) if (file.type === 'chunk')
      this.emitFile({type: 'asset', fileName: file.fileName + '.br', source: brotliCompressSync(file.code)});
  }}],
});
