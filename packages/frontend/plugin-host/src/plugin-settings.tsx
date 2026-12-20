import { useI18n } from '@affine/i18n';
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
  const t = useI18n();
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
    return <p>{t['com.affine.plugins.off']()}</p>;
  }
  if (pluginId) {
    const entry = runtime.entries.get(pluginId);
    if (!entry || !isEnabled(entry.status)) {
      return <p>{t['com.affine.plugins.unavailable']()}</p>;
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
        <h3>{t['com.affine.plugins.title']()}</h3>
        {(api || runtime.mobile) && (
          <button
            aria-expanded={installing}
            onClick={() => setInstalling(v => !v)}
          >
            <Glyph
              path={installing ? 'M6 6l12 12M6 18 18 6' : 'M12 5v14M5 12h14'}
            />
            {api
              ? t['com.affine.plugins.add']()
              : t['com.affine.plugins.server']()}
          </button>
        )}
      </div>
      <p>
        {t['com.affine.plugins.enabled-count']({
          enabled: String(
            entries.filter(entry => isEnabled(entry.status)).length
          ),
          total: String(entries.length),
        })}
      </p>
      {runtime.needsReload && (
        <button onClick={() => location.reload()}>
          {t['com.affine.plugins.reload-editors']()}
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
            aria-label={t['com.affine.plugins.search']()}
            placeholder={t['com.affine.plugins.search-placeholder']()}
            value={filter}
            onChange={event => setFilter(event.target.value)}
          />
          <select
            aria-label={t['com.affine.plugins.filter']()}
            value={statusFilter}
            onChange={event => setStatusFilter(event.target.value)}
          >
            <option value="all">{t['com.affine.plugins.filter.all']()}</option>
            <option value="enabled">
              {t['com.affine.plugins.filter.enabled']()}
            </option>
            <option value="disabled">
              {t['com.affine.plugins.filter.disabled']()}
            </option>
            <option value="issues">
              {t['com.affine.plugins.filter.issues']()}
            </option>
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
            ? t['com.affine.plugins.no-match']()
            : api
              ? t['com.affine.plugins.empty-desktop']()
              : t['com.affine.plugins.empty-server']()}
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
        <small>{t['com.affine.plugins.help']()}</small>
        <small>{t['com.affine.plugins.trust']()}</small>
      </div>
    </section>
  );
}
