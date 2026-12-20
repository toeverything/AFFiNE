// Scoped to host dialogs, including those mounted outside the React tree.
// Inherit the active AFFiNE theme without importing the app before boot.
export const panelStyle = `
dialog.affine-ext-panel {
  --ext-surface: var(--affine-v2-dialog-background-primary, Canvas);
  --ext-line: var(--affine-v2-layer-insideBorder-border, #8884);
  --ext-hover: var(--affine-v2-layer-background-hoverOverlay, #8882);
  --ext-muted: var(--affine-v2-text-secondary, #777);
  --ext-accent: var(--affine-v2-button-primary, #1e96eb);
  position: fixed;
  inset: 0;
  margin: auto;
  box-sizing: border-box;
  width: min(var(--panel-width, 480px), calc(100vw - 32px));
  max-width: 100vw;
  max-height: min(85dvh, 800px);
  padding: 0;
  border: 1px solid var(--ext-line);
  border-radius: var(--affine-popover-radius, 12px);
  background: var(--ext-surface);
  color: var(--affine-v2-text-primary, CanvasText);
  box-shadow: var(--affine-menu-shadow, 0 8px 32px #0002);
  font: 400 14px/1.5 var(--affine-font-family, system-ui);
  overflow: hidden;
  overscroll-behavior: contain;
  text-align: start;
}
.affine-ext-panel[open] {
  display: flex;
  flex-direction: column;
}
.affine-ext-panel::backdrop {
  background: rgb(15 22 32 / 22%);
}
dialog.affine-ext-panel.ext-anchored {
  margin: 0;
  inset: var(--panel-top) auto var(--panel-bottom) var(--panel-left);
  max-height: min(65dvh, var(--panel-space));
  box-shadow:
    0 2px 6px #0001,
    0 8px 26px #0002;
}
dialog.affine-ext-panel.ext-anchored::backdrop {
  background: transparent;
}
.ext-anchored .ext-heading {
  padding: 12px 12px 10px 16px;
}
.ext-anchored .ext-heading h3 {
  font-size: 14px;
}
.ext-anchored .ext-content {
  padding: 0 16px 16px;
}
.affine-ext-panel button:disabled {
  opacity: 0.55;
  cursor: default;
}
@media (prefers-reduced-motion: no-preference) {
  .affine-ext-panel[open] {
    animation: ext-open 0.14s ease-out;
  }
  @keyframes ext-open {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
  }
}
.affine-ext-panel .ext-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 18px 18px 14px 22px;
}
.affine-ext-panel .ext-heading h3 {
  margin: 0;
  font: inherit;
  font-size: 16px;
  font-weight: 600;
  overflow-wrap: anywhere;
}
.affine-ext-panel .ext-content {
  padding: 0 22px 22px;
  overflow: auto;
  overscroll-behavior: contain;
  overflow-wrap: anywhere;
  min-height: 0;
}
.affine-ext-panel :is(button, input, textarea) {
  font: inherit;
  color: inherit;
  box-sizing: border-box;
}
.affine-ext-panel button {
  cursor: pointer;
  border-radius: 6px;
  border: 0;
  background: none;
  min-height: 30px;
  padding: 4px 10px;
  transition: background-color 0.12s;
}
.affine-ext-panel button:hover {
  background: var(--ext-hover);
}
.affine-ext-panel button:focus-visible,
.affine-ext-panel summary:focus-visible {
  outline: 2px solid var(--ext-accent);
  outline-offset: -2px;
}
.affine-ext-panel .ext-close {
  position: relative;
  flex: none;
  width: 28px;
  min-height: 28px;
  padding: 0;
  font-size: 0;
  color: var(--affine-v2-icon-primary, #777);
}
.affine-ext-panel .ext-close::before,
.affine-ext-panel .ext-close::after {
  content: '';
  position: absolute;
  inset: 0;
  margin: auto;
  width: 15px;
  height: 1.5px;
  background: currentColor;
  border-radius: 1px;
  transform: rotate(45deg);
}
.affine-ext-panel .ext-close::after {
  transform: rotate(-45deg);
}
.affine-ext-panel .ext-field {
  width: 100%;
  padding: 8px 10px;
  background: var(--affine-v2-input-background, Canvas);
  border: 1px solid var(--ext-line);
  border-radius: 7px;
  outline: none;
}
.affine-ext-panel .ext-field:focus {
  border-color: var(--ext-accent);
  box-shadow: var(--affine-active-shadow, 0 0 0 2px #1e96eb33);
}
.affine-ext-panel .ext-footer {
  display: flex;
  gap: 8px;
  justify-content: flex-end;
  margin-top: 20px;
}
.affine-ext-panel .ext-accept {
  background: var(--ext-accent);
  color: white;
  font-weight: 500;
  min-width: 70px;
}
.affine-ext-panel .ext-accept:hover {
  background: var(--ext-accent);
  filter: brightness(0.94);
}
.affine-ext-panel .ext-options {
  overflow: auto;
  max-height: 48dvh;
  margin: 0 -6px;
  padding: 0 2px;
  overscroll-behavior: contain;
}
.affine-ext-panel .ext-field + .ext-options {
  margin-top: 12px;
}
.affine-ext-panel .ext-options button:not([hidden]) {
  width: 100%;
  display: flex;
  align-items: baseline;
  gap: 12px;
  text-align: start;
  justify-content: space-between;
  padding: 8px;
  overflow-wrap: anywhere;
}
.affine-ext-panel .ext-options small {
  color: var(--ext-muted);
  font: 12px/1.5 var(--affine-font-code-family, monospace);
  max-width: 38%;
  flex: none;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.affine-ext-panel .ext-empty {
  padding: 24px;
  color: var(--ext-muted);
  text-align: center;
}
.affine-ext-panel iframe {
  max-width: 100%;
}
dialog.affine-ext-sheet {
  margin: auto 0 0;
  width: 100%;
  max-height: 82dvh;
  border: none;
  border-radius: 18px 18px 0 0;
}
button.ext-launcher {
  position: fixed;
  z-index: 5;
  bottom: calc(124px + env(safe-area-inset-bottom));
  inset-inline-end: 12px;
  width: 44px;
  height: 44px;
  border-radius: 14px;
  cursor: pointer;
  display: grid;
  place-items: center;
  color: var(--affine-v2-icon-primary, CanvasText);
  background: var(--affine-v2-dialog-background-primary, Canvas);
  border: 1px solid var(--affine-v2-layer-insideBorder-border, #8883);
  box-shadow:
    0 2px 6px #0001,
    0 4px 16px #0001;
  touch-action: manipulation;
}
.affine-ext-sheet .ext-actions,
.affine-ext-sheet .ext-mobile-nav {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 6px;
}
.affine-ext-sheet .ext-actions {
  padding: 2px 0 14px;
  border-bottom: 1px solid var(--ext-line);
  margin-bottom: 8px;
}
.affine-ext-sheet .ext-actions button {
  display: flex;
  text-align: start;
  align-items: center;
  gap: 8px;
  padding: 9px;
  font-size: 13px;
  background: var(--affine-v2-layer-background-secondary, #8881);
  border-radius: 9px;
  line-height: 1.35;
}
.affine-ext-sheet .ext-actions button:active {
  background: var(--ext-hover);
}
.affine-ext-sheet .ext-actions svg {
  flex: none;
  color: var(--affine-v2-icon-primary, #777);
}
.affine-ext-sheet .ext-actions button:first-child svg {
  color: var(--ext-accent);
}
.affine-ext-sheet .ext-excerpt {
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  margin: 0 4px 12px;
  border-inline-start: 2px solid var(--ext-accent);
  padding-inline-start: 10px;
  color: var(--ext-muted);
}
.affine-ext-sheet .ext-mobile-nav > div {
  min-width: 0;
}
.affine-ext-sheet .ext-mobile-nav > div:only-child {
  grid-column: 1/-1;
}
.affine-ext-sheet .ext-mobile-nav button {
  gap: 8px;
}
.affine-ext-sheet details .ext-field {
  margin: 4px 0 8px;
}
.affine-ext-sheet .ext-heading {
  padding: 12px 14px 10px 20px;
  border-bottom: 1px solid var(--ext-line);
}
.affine-ext-sheet .ext-content {
  padding: 12px 14px calc(14px + env(safe-area-inset-bottom));
}
.affine-ext-sheet details {
  padding: 8px 0;
  border-top: 1px solid var(--ext-line);
  margin-top: 10px;
}
.affine-ext-sheet summary {
  padding: 10px 6px;
  cursor: pointer;
  font-weight: 500;
}
.affine-ext-sheet details button {
  display: block;
  width: 100%;
  text-align: start;
  padding: 11px 6px;
}
@media (pointer: coarse), (max-width: 600px) {
  .affine-ext-panel .ext-heading {
    padding: 12px 12px 12px 18px;
  }
  .affine-ext-panel .ext-content {
    padding-inline: 16px;
  }
  .affine-ext-panel button {
    min-height: 42px;
  }
  .affine-ext-panel .ext-field {
    font-size: 16px;
  }
  .affine-ext-panel .ext-close {
    width: 36px;
    min-height: 36px;
  }
}
`;
