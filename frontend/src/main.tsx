import { createRoot } from 'react-dom/client';
import App from './App';
import './style.css';

// Remove the known tracking value while preserving other query parameters.
const url = new URL(window.location.href);
const trackingEntries = [...url.searchParams.entries()].filter(([key, value]) => key.toLowerCase() === 'utm_source' && value.toLowerCase() === 'chatgpt.com');
if (trackingEntries.length) {
  trackingEntries.forEach(([key, value]) => url.searchParams.delete(key, value));
  window.history.replaceState(window.history.state, '', `${url.pathname}${url.search}${url.hash}`);
}

createRoot(document.getElementById('root')!).render(<App />);
