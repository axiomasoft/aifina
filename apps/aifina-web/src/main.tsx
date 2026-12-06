import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';

const rootEl = document.getElementById('root');
if (rootEl === null) {
  throw new Error('aifina.web.missing_root_mount_element');
}

createRoot(rootEl).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
