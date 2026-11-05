import { mount } from 'svelte';
import './app.css';
import './components/global.css';
import App from './App.svelte';

export default mount(App, { target: document.getElementById('app')! });
