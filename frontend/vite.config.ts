import {defineConfig} from 'vite';
import react from '@vitejs/plugin-react';

// `just dev` runs the backend on this port; Vite proxies the API to it.
const backend = `http://127.0.0.1:${process.env.CASTLE_BACKEND_PORT ?? 8072}`;

export default defineConfig({
  plugins: [react()],
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    chunkSizeWarningLimit: Infinity,
  },
  server: {
    port: 5173,
    strictPort: true,
    // Keep the Host header (localhost): the backend refuses other names.
    proxy: {'/api': {target: backend}},
  },
});
