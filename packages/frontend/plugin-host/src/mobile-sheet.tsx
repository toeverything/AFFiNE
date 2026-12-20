import { useI18n } from '@affine/i18n';
import { useRef, useState } from 'react';

import type { Target } from './actions';
import { Glyph } from './glyph';
import { panelStyle } from './panel-style';
import { isEnabled } from './plugin';
import { editor, host } from './runtime';
import { PluginSlot, usePluginSlot } from './slots';
import { notify } from './ui';

export function MobilePluginSheet() {
  const t = useI18n();
  const dialog = useRef<HTMLDialogElement>(null);
  const [at, setAt] = useState<Target>();
  const [filter, setFilter] = useState('');
  const [expanded, setExpanded] = useState(false);
  const capture = useRef<Target | undefined>(undefined);
  const sidebar = usePluginSlot('doc.sidebar');
  const appSidebar = usePluginSlot('app.sidebar');
  const runtime = host;
  if (!runtime) {
    return null;
  }
  const commands = [...runtime.entries.values()]
    .filter(entry => isEnabled(entry.status))
    .flatMap(entry => entry.manifest.contributes.commands);
  if (!sidebar && !appSidebar && !commands.length) {
    return null;
  }
  const actions = at ? runtime.actions.forTarget(at, 'mobile') : [];
  const visible = commands.filter(
    command =>
      (!at || !command.editor?.surfaces.includes('mobile')) &&
      [command.title, ...(command.editor?.aliases ?? [])]
        .join(' ')
        .toLowerCase()
        .includes(filter.trim().toLowerCase())
  );
  return (
    <>
      <style>{panelStyle}</style>
      <button
        className="ext-launcher"
        aria-label={t['com.affine.plugins.title']()}
        aria-haspopup="dialog"
        onPointerDown={event => {
          if (event.pointerType === 'mouse') {
            event.preventDefault();
          }

          const targets = runtime.actions.read();
          capture.current = targets.length === 1 ? targets[0] : undefined;
        }}
        onClick={event => {
          const targets = runtime.actions.read();
          setAt(
            (event.detail && capture.current) ||
              (targets.length === 1 ? targets[0] : undefined)
          );
          capture.current = undefined;
          setFilter('');
          setExpanded(false);
          dialog.current?.showModal();
        }}
      >
        <Glyph />
      </button>
      <dialog
        ref={dialog}
        className="affine-ext-panel affine-ext-sheet"
        aria-label={t['com.affine.plugins.title']()}
        onClick={event => {
          if (
            event.target === event.currentTarget &&
            event.clientY < event.currentTarget.getBoundingClientRect().top
          ) {
            dialog.current?.close();
          }
        }}
      >
        <div className="ext-heading">
          <h3>
            {actions.length
              ? at?.selected
                ? t['com.affine.plugins.selected-text']()
                : t['com.affine.plugins.block-actions']()
              : t['com.affine.plugins.title']()}
          </h3>
          <button
            className="ext-close"
            aria-label={t['com.affine.plugins.close']()}
            onClick={() => dialog.current?.close()}
          >
            {t['com.affine.plugins.close']()}
          </button>
        </div>
        <div className="ext-content">
          {!!actions.length && at && (
            <>
              {at.selected && <p className="ext-excerpt">{at.selected}</p>}
              <div className="ext-actions">
                {actions.map(item => (
                  <button
                    key={item.id}
                    onClick={() => {
                      dialog.current?.close();
                      editor?.run(item.id, at);
                    }}
                  >
                    <Glyph path={item.icon} />
                    {item.title}
                  </button>
                ))}
              </div>
            </>
          )}
          <PluginSlot
            id="doc.sidebar"
            docId={runtime.binding.activeDocId}
            workspaceId={runtime.binding.current?.id}
          />
          <div className="ext-mobile-nav">
            <PluginSlot id="app.sidebar" />
          </div>
          {commands.length > 0 && (
            <details
              open={expanded}
              onToggle={event => setExpanded(event.currentTarget.open)}
            >
              <summary>{t['com.affine.plugins.commands']()}</summary>
              {expanded && (
                <input
                  type="search"
                  className="ext-field"
                  aria-label={t['com.affine.plugins.find-command']()}
                  placeholder={t['com.affine.plugins.find-command']()}
                  value={filter}
                  onChange={event => setFilter(event.target.value)}
                />
              )}
              {!visible.length && (
                <div className="ext-empty">
                  {t['com.affine.plugins.no-commands']()}
                </div>
              )}
              {visible.map(command => (
                <button
                  type="button"
                  key={command.id}
                  onClick={() => {
                    dialog.current?.close();
                    runtime
                      .execute(
                        command.id,
                        ...(command.editor && at ? [at] : [])
                      )
                      .catch(error => notify(String(error)));
                  }}
                >
                  {command.title}
                </button>
              ))}
            </details>
          )}
        </div>
      </dialog>
    </>
  );
}
