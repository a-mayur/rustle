import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [svelte()],
  build: {
    cssCodeSplit: false,
    modulePreload: false,
    // Fixed names: crates/rustle-server embeds these files with include_bytes!.
    rolldownOptions: {
      output: { entryFileNames: 'app.js', assetFileNames: 'app[extname]' },
    },
  },
  // The logo is in packaging/, outside this folder.
  server: { fs: { allow: ['..'] }, proxy: { '/api': { target: 'http://127.0.0.1:8760', ws: true } } },
});
