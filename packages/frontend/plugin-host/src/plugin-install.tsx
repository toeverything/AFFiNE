import { useState } from 'react';

import type { Desktop } from './desktop-bridge';
import { trustedServerKey } from './startup';
import { notify } from './ui';

export type Perform = (operation: () => Promise<void>) => void;

export function TrustedServer() {
  const [server, setServer] = useState(
    () => localStorage.getItem(trustedServerKey) ?? ''
  );

  function save() {
    try {
      if (server) {
        const url = new URL(server);
        if (url.protocol !== 'https:' || url.username || url.password) {
          throw new Error('Use an HTTPS origin without credentials');
        }
        if (
          !confirm(
            `Allow ${url.origin} to install and update code with access to all documents?`
          )
        ) {
          return;
        }
        localStorage.setItem(trustedServerKey, url.origin);
      } else {
        localStorage.removeItem(trustedServerKey);
      }
      location.reload();
    } catch (err) {
      notify(String(err));
    }
  }
  return (
    <fieldset className="ext-install">
      <legend>Trusted plugin server</legend>
      <label>
        HTTPS origin{' '}
        <input
          type="url"
          value={server}
          onChange={event => setServer(event.target.value)}
        />
      </label>
      <button onClick={save}>Save and reload</button>
    </fieldset>
  );
}

export function DesktopInstall({
  api,
  busy,
  perform,
}: {
  api: Desktop;
  busy: boolean;
  perform: Perform;
}) {
  const [source, setSource] = useState('');
  const [hash, setHash] = useState('');

  return (
    <fieldset className="ext-install" disabled={busy}>
      <legend>Install a trusted plugin</legend>
      <p>
        Plugins can read your documents. Native plugins run with your computer
        account’s permissions.
      </p>
      <div className="ext-choices">
        {[false, true].map(folder => (
          <button
            key={String(folder)}
            onClick={() => {
              perform(async () => {
                const chosen = await api.choose(folder);
                if (chosen) {
                  setSource(chosen);
                  setHash('');
                }
              });
            }}
          >
            {folder ? 'Choose folder' : 'Choose ZIP'}
          </button>
        ))}
      </div>
      <input
        aria-label="Plugin path or URL"
        placeholder="Local path or HTTPS URL"
        value={source}
        onChange={event => setSource(event.target.value)}
      />
      <input
        aria-label="Expected SHA-256"
        placeholder="SHA-256 (required for URLs)"
        value={hash}
        onChange={event => setHash(event.target.value)}
      />
      <button
        className="ext-color"
        disabled={!source.trim() || (source.startsWith('https://') && !hash)}
        onClick={() => {
          perform(async () => {
            await api.install(source.trim(), hash.trim() || undefined);
            location.reload();
          });
        }}
      >
        Install plugin
      </button>
    </fieldset>
  );
}
