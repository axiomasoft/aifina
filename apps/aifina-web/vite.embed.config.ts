import {brotliCompressSync, gzipSync} from 'node:zlib';
import {defineConfig} from 'vite';
export default defineConfig({
  build: { target: 'es2022', outDir: 'dist-embed', emptyOutDir: true, minify: 'esbuild',
    lib: {entry: 'src/embed/dealInvoices.ts', formats: ['es'], fileName: () => 'aifina-deal-invoices.js'} },
  plugins: [{ name: 'brotli-embed', generateBundle(_, bundle) {
    for (const file of Object.values(bundle)) if (file.type === 'chunk') {
      const size = gzipSync(file.code).length;
      if (size > 25 * 1024 || file.imports.length || file.dynamicImports.length || Object.keys(file.modules).some(id => id.includes('node_modules') && !id.includes('/canonicalize/')))
        this.error('Embed exceeds standalone budget');
      console.log('Standalone embed gzip bytes', size);
      this.emitFile({type: 'asset', fileName: file.fileName + '.br', source: brotliCompressSync(file.code)});
    }
  }}],
});
