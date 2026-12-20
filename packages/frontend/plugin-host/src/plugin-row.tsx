import { useI18n } from '@affine/i18n';

import type { Desktop } from './desktop-bridge';
import { Glyph } from './glyph';
import type { Host } from './host';
import { type Entry, isEnabled } from './plugin';
import type { Perform } from './plugin-install';
import { SettingsForm } from './settings-form';
import { PluginSlot } from './slots';

type PluginRowProps = {
  entry: Entry;
  runtime: Host;
  api?: Desktop;
  busy: boolean;
  open: boolean;
  toggle: () => void;
  perform: Perform;
};

export function PluginRow({
  entry,
  runtime,
  api,
  busy,
  open,
  toggle,
  perform,
}: PluginRowProps) {
  const t = useI18n();
  const { manifest, status, source, reason } = entry;
  const entries = [...runtime.entries.values()];
  const name = (id: string) => runtime.entries.get(id)?.manifest.name ?? id;
  const enabled = isEnabled(status);
  const statusKey = status === 'pending reload' ? 'pending' : status;
  const toggleLabel = enabled ? t.Disable() : t.Enable();
  const dependencies = Object.keys(manifest.dependencies);
  const dependents = runtime
    .dependents(manifest.id)
    .map(entry => entry.manifest.name);

  function changeEnabled() {
    if (
      enabled &&
      dependents.length &&
      !confirm(
        t['com.affine.plugins.disable-dependents']({
          name: manifest.name,
          dependents: dependents.join(', '),
        })
      )
    ) {
      return;
    }
    perform(async () => {
      await runtime.enable(manifest.id, !enabled);
      if (entries.some(entry => entry.status === 'pending reload')) {
        location.reload();
      }
    });
  }

  function remove() {
    if (!api) {
      return;
    }
    let message = t['com.affine.plugins.remove-confirm']({
      name: manifest.name,
    });
    if (dependents.length) {
      message +=
        ' ' +
        t['com.affine.plugins.remove-dependents']({
          dependents: dependents.join(', '),
        });
    }
    if (!confirm(message)) {
      return;
    }
    perform(async () => {
      await api.remove(manifest.id);
      runtime.clearDeviceData(manifest.id);
      location.reload();
    });
  }

  return (
    <article data-plugin={manifest.id} data-enabled={enabled}>
      <div className="ext-summary">
        <button
          onClick={toggle}
          aria-expanded={open}
          aria-label={t['com.affine.plugins.details']({ name: manifest.name })}
        >
          <span className="ext-symbol">
            <Glyph path={manifest.icon} />
          </span>
          <span className="ext-info">
            <strong>
              {manifest.name} <small>{manifest.version}</small>
            </strong>
            <small>
              {manifest.description ??
                manifest.contributes.commands[0]?.title ??
                manifest.id}
            </small>
          </span>
        </button>
        <button
          className="ext-more"
          aria-label={t['com.affine.plugins.details-toggle']({
            name: manifest.name,
          })}
          aria-expanded={open}
          onClick={toggle}
        >
          <Glyph path="m9 6 6 6-6 6" />
        </button>
        {status === 'pending reload' ? (
          <button onClick={() => location.reload()}>
            {t['com.affine.plugins.reload']()}
          </button>
        ) : (
          <button
            className="ext-switch"
            aria-label={toggleLabel}
            aria-pressed={enabled}
            title={`${toggleLabel} ${manifest.name}`}
            disabled={busy}
            onClick={changeEnabled}
          >
            <span />
          </button>
        )}
      </div>
      {reason && <p role="alert">{reason}</p>}
      {open && (
        <div className="ext-details">
          <p>
            <b>
              {source.bundled
                ? t['com.affine.plugins.included']()
                : api
                  ? t['com.affine.plugins.installed']()
                  : t['com.affine.plugins.server']()}
            </b>{' '}
            · {manifest.tier} · {t[`com.affine.plugins.status.${statusKey}`]()}
          </p>
          <code>{manifest.id}</code>
          <p>
            <b>{t['com.affine.plugins.permissions']()}</b>{' '}
            {manifest.capabilities.join(', ') ||
              t['com.affine.plugins.none-requested']()}
          </p>
          {!!dependencies.length && (
            <p>
              <b>{t['com.affine.plugins.requires']()}</b>{' '}
              {dependencies.map(name).join(', ')}
            </p>
          )}
          {!!dependents.length && (
            <p>
              <b>{t['com.affine.plugins.used-by']()}</b> {dependents.join(', ')}
            </p>
          )}
          {manifest.contributes.commands.map(command => (
            <div key={command.id} className="ext-command">
              <span>{command.editor?.title ?? command.title}</span>
              <kbd>
                {command.keybinding
                  ?.replace('$mod', 'Ctrl/⌘')
                  .replace(/Key([A-Z])/, '$1') ??
                  (command.editor?.surfaces.includes('slash')
                    ? `/${command.editor.aliases?.[0] ?? command.id.split('.').at(-1)}`
                    : '')}
              </kbd>
            </div>
          ))}
          {api && !source.bundled && (
            <button className="ext-danger" disabled={busy} onClick={remove}>
              {t['com.affine.plugins.remove']()}
            </button>
          )}
          {enabled && source.schema && entry.validate && (
            <SettingsForm
              runtime={runtime}
              key={`${manifest.id}:${runtime.binding.workspaceRevision}`}
              id={manifest.id}
              schema={source.schema}
            />
          )}
          {enabled && <PluginSlot id="settings" owner={manifest.id} />}
        </div>
      )}
    </article>
  );
}
