import { mount } from 'svelte';
import './app.css';
import './components/global.css';
import App from './App.svelte';
import { initTheme } from './lib/themestate.svelte';

import { installLineEdit } from './lib/lineedit';

initTheme();
installLineEdit();

export default mount(App, { target: document.getElementById('app')! });
