import { mount } from 'svelte';
import { getCurrentWindow } from '@tauri-apps/api/window';
import './app.css';
import App from './App.svelte';
import { store } from './lib/state.svelte.js';

// Freeze repeating animations while the window is hidden or minimized.
const win = getCurrentWindow();
let minimized = false;
const sync = () =>
  document.documentElement.classList.toggle('paused', document.hidden || minimized);
document.addEventListener('visibilitychange', sync);
win.onResized(async () => {
  minimized = await win.isMinimized();
  sync();
});
sync();

store.start();
mount(App, { target: document.getElementById('app') });
