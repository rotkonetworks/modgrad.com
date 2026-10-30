import 'virtual:uno.css';
import './app.css';
import { render } from 'solid-js/web';
import App from '@/App';
import { takeEntry } from '@/stores/account';

// /login, /account and one-time #email= / #ssh= tokens: rewritten before anything reads the URL
takeEntry();

// the static hint for agents that read the HTML; the app shows its own
document.getElementById('agent-hint')?.remove();
render(() => <App />, document.getElementById('app')!);
