import { mount } from 'svelte';
import { getCurrentWindow } from '@tauri-apps/api/window';
import './app.css';
import App from './App.svelte';
import { store } from './lib/state.svelte.js';
import { alignAnimations } from './lib/align.js';

// Freeze repeating animations while nobody can see them: window hidden or minimized,
// or not focused (no occlusion event exists, so losing focus is the proxy: a window
// covered by another one is almost always unfocused). Elements scrolled out of view
// are paused separately (inView.js).
const win = getCurrentWindow();
let minimized = false;
let focused = document.hasFocus();
const sync = () =>
  document.documentElement.classList.toggle('paused', document.hidden || minimized || !focused);
document.addEventListener('visibilitychange', sync);
win.onResized(async () => {
  minimized = await win.isMinimized();
  sync();
});
win.onFocusChanged(({ payload }) => {
  focused = payload;
  sync();
});
sync();

alignAnimations();
store.start();
mount(App, { target: document.getElementById('app') });
