import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [react()],
  build: {
    target: 'es2022',
    rollupOptions: {
      input: { app: 'index.html', accounting: 'src/federation/FederatedAccountingSlot.tsx' },
      preserveEntrySignatures: 'strict',
      output: { entryFileNames: chunk => chunk.name === 'accounting' ? 'accounting.js' : 'assets/[name]-[hash].js' },
    },
    outDir: 'dist',
    emptyOutDir: true,
  },
});
