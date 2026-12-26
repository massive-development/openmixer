import { getCurrentWindow } from '@tauri-apps/api/window';
import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import VideoOutput from './VideoOutput.svelte';

const target = document.getElementById('app');
if (!target) {
  throw new Error('index.html has no #app element');
}

// The video output window shows the picture and nothing else (label set by the shell).
const output = '__TAURI_INTERNALS__' in window && getCurrentWindow().label === 'video-output';

export default mount(output ? VideoOutput : App, { target });
