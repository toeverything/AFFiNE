import './setup';

import { appConfigProxy } from '@affine/core/components/hooks/use-app-config-storage';
import { Telemetry } from '@affine/core/components/telemetry';
import { bootPluginHost } from '@affine/plugin-host';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';

function main() {
  // load persistent config for electron
  // TODO(@Peng): should be sync, but it's not necessary for now
  appConfigProxy
    .getSync()
    .catch(() => console.error('failed to load app config'));

  return mountApp();
}

async function mountApp() {
  await bootPluginHost('desktop');
  const { App } = await import('./app');
  // oxlint-disable-next-line typescript/no-non-null-assertion
  const root = document.getElementById('app')!;
  createRoot(root).render(
    <StrictMode>
      <Telemetry />
      <App />
    </StrictMode>
  );
}

main().catch(err => {
  console.error('Failed to bootstrap app', err);
});
