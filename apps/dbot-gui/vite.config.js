import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

export default defineConfig({
  plugins: [svelte()],
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  // Unminified CSS keeps the Hallmark stamp comment on its first line.
  build: { target: 'safari15', outDir: 'dist', cssMinify: false },
});
