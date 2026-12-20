import './setup';

import { Telemetry } from '@affine/core/components/telemetry';
import { bootPluginHost } from '@affine/plugin-host';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';

async function mountApp() {
  await bootPluginHost('mobile');
  const { App } = await import('./app');
  // oxlint-disable-next-line no-non-null-assertion
  const root = document.getElementById('app')!;
  createRoot(root).render(
    <StrictMode>
      <Telemetry />
      <App />
    </StrictMode>
  );
}

mountApp().catch(err => {
  console.error('Failed to bootstrap app', err);
});
