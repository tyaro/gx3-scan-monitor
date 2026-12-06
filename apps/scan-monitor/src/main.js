import '@banto/theme/css';
import './style.css';
import { mount } from 'svelte';
import App from './App.svelte';
import MultiApp from './MultiApp.svelte';

mount(location.pathname === '/multi' ? MultiApp : App, { target: document.getElementById('app') });
