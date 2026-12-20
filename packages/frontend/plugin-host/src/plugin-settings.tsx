import { useMemo, useState } from 'react';

import { desktop } from './desktop-bridge';
import { Glyph } from './glyph';
import { type Entry, isEnabled } from './plugin';
import { DesktopInstall, TrustedServer } from './plugin-install';
import { PluginRow } from './plugin-row';
import { host, usePluginRevision } from './runtime';
import { SettingsForm } from './settings-form';
import { settingsStyle } from './settings-style';
import { PluginSlot } from './slots';

function matchesStatus(entry: Entry, filter: string) {
  switch (filter) {
    case 'issues':
      return !!entry.reason || entry.status === 'failed';
    case 'enabled':
      return isEnabled(entry.status);
    case 'disabled':
      return !isEnabled(entry.status);
    default:
      return true;
  }
}

export function usePluginSettingsTabs() {
  const version = usePluginRevision();
  return useMemo(() => {
    if (!host || version === 0) {
      return [];
    }
    return [...host.entries.values()]
      .filter(
        entry =>
          isEnabled(entry.status) &&
          (entry.manifest.contributes.settings ||
            entry.manifest.contributes.slots.some(s => s.slot === 'settings'))
      )
      .map(({ manifest }) => ({
        key: `plugin:${manifest.id}` as const,
        title: manifest.name,
        testId: `plugin-settings-${manifest.id}`,
      }));
  }, [version]);
}

export function PluginSettings({ pluginId }: { pluginId?: string } = {}) {
  usePluginRevision();
  const [filter, setFilter] = useState('');
  const [statusFilter, setStatusFilter] = useState('all');
  const [expanded, setExpanded] = useState<string>();
  const [installing, setInstalling] = useState(false);
  const [busy, setBusy] = useState(false);
  const [issue, setIssue] = useState('');
  const runtime = host;
  const api = desktop();
  if (!runtime) {
    return <p>Plugin host disabled</p>;
  }
  if (pluginId) {
    const entry = runtime.entries.get(pluginId);
    if (!entry || !isEnabled(entry.status)) {
      return <p>Plugin unavailable</p>;
    }
    return (
      <section className="ext-settings">
        <style>{settingsStyle}</style>
        <h3>{entry.manifest.name}</h3>
        {entry.source.schema && entry.validate && (
          <SettingsForm
            key={`${pluginId}:${runtime.binding.workspaceRevision}`}
            runtime={runtime}
            id={pluginId}
            schema={entry.source.schema}
          />
        )}
        <PluginSlot id="settings" owner={pluginId} />
      </section>
    );
  }
  const entries = [...runtime.entries.values()];

  const query = filter.trim().toLowerCase();
  const visible = entries.filter(entry => {
    if (!matchesStatus(entry, statusFilter)) {
      return false;
    }
    const { name, id, description, contributes } = entry.manifest;
    return [
      name,
      id,
      description,
      ...contributes.commands.map(command => command.title),
    ]
      .join(' ')
      .toLowerCase()
      .includes(query);
  });

  function perform(operation: () => Promise<void>) {
    setBusy(true);
    setIssue('');
    Promise.resolve()
      .then(operation)
      .finally(() => setBusy(false))
      .catch(error => {
        setIssue(error instanceof Error ? error.message : String(error));
      });
  }

  return (
    <section className="ext-settings">
      <style>{settingsStyle}</style>
      <div className="ext-head">
        <h3>Plugins</h3>
        {(api || runtime.mobile) && (
          <button
            aria-expanded={installing}
            onClick={() => setInstalling(v => !v)}
          >
            <Glyph
              path={installing ? 'M6 6l12 12M6 18 18 6' : 'M12 5v14M5 12h14'}
            />
            {api ? 'Add plugin' : 'Server'}
          </button>
        )}
      </div>
      <p>
        {entries.filter(entry => isEnabled(entry.status)).length} of{' '}
        {entries.length} enabled
      </p>
      {runtime.needsReload && (
        <button onClick={() => location.reload()}>
          Reload to refresh open editors
        </button>
      )}

      {runtime.mobile && installing && <TrustedServer />}
      {api && installing && (
        <DesktopInstall api={api} perform={perform} busy={busy} />
      )}
      {entries.length > 0 && (
        <div className="ext-line">
          <input
            type="search"
            aria-label="Search plugins"
            placeholder="Search plugins and commands…"
            value={filter}
            onChange={event => setFilter(event.target.value)}
          />
          <select
            aria-label="Filter plugins"
            value={statusFilter}
            onChange={event => setStatusFilter(event.target.value)}
          >
            <option value="all">All</option>
            <option value="enabled">Enabled</option>
            <option value="disabled">Disabled</option>
            <option value="issues">Needs attention</option>
          </select>
        </div>
      )}
      {issue && <p role="alert">{issue}</p>}
      {runtime.errors.map((error, i) => (
        <p role="alert" key={i}>
          {error}
        </p>
      ))}
      {!visible.length && (
        <p className="ext-empty">
          {entries.length
            ? 'No matching plugins'
            : api
              ? 'Add a ZIP or folder to get started.'
              : 'No plugins are available from this server.'}
        </p>
      )}

      {visible.map(entry => (
        <PluginRow
          key={entry.manifest.id}
          entry={entry}
          runtime={runtime}
          api={api}
          busy={busy}
          open={expanded === entry.manifest.id}
          perform={perform}
          toggle={() =>
            setExpanded(current =>
              current === entry.manifest.id ? undefined : entry.manifest.id
            )
          }
        />
      ))}
      <div className="ext-help">
        <small>
          Open a plugin to see its commands, permissions and dependencies.
        </small>
        <small>
          Only enable trusted plugins. They can access your documents.
        </small>
      </div>
    </section>
  );
}
