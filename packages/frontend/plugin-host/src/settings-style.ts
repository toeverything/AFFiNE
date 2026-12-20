// Shared by the settings pane and mobile preferences. Keep styles local:
// settings slots may mount their own controls next to the generated form.
export const settingsStyle = `
.ext-settings {
  --line: var(--affine-v2-layer-insideBorder-border, #8884);
  --muted: var(--affine-v2-text-secondary, #797979);
  --hover: var(--affine-v2-layer-background-hoverOverlay, #8882);
  --accent: var(--affine-primary-color, #1e96eb);
  --raised: var(--affine-v2-layer-background-secondary, #8881);
  color: var(--affine-v2-text-primary, inherit);
  min-width: 0;
  width: 100%;
  box-sizing: border-box;
  font: 400 14px/1.5 var(--affine-font-family, system-ui);
  padding: 12px 16px 28px;
  overflow: auto;
  overflow-wrap: anywhere;
  text-align: start;
}
.ext-settings :is(h3, p, fieldset) {
  margin: 0;
  padding: 0;
  min-width: 0;
  border: 0;
}
.ext-settings h3 {
  font: 600 19px/1.4 var(--affine-font-family, system-ui);
  flex: 1;
}
.ext-settings p,
.ext-settings small {
  color: var(--muted);
  font-size: 13px;
}
.ext-settings :is(button, input, textarea, select) {
  font: inherit;
  color: inherit;
  box-sizing: border-box;
}
.ext-settings button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  cursor: pointer;
  white-space: normal;
  padding: 5px 10px;
  min-height: 32px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: transparent;
}
.ext-settings button:disabled {
  opacity: 0.5;
  cursor: default;
}
.ext-settings button:hover:not(:disabled) {
  background: var(--hover);
}
.ext-settings :is(button, summary):focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.ext-settings :is(input:not([type='checkbox']), textarea, select) {
  width: 100%;
  min-width: 0;
  padding: 7px 10px;
  border: 1px solid var(--line);
  background: transparent;
  border-radius: 7px;
  outline: none;
  resize: vertical;
}
.ext-settings :is(input, textarea, select):focus {
  border-color: var(--accent);
  box-shadow: 0 0 0 2px #1e96eb22;
}
.ext-settings-form input[type='checkbox'] {
  appearance: auto;
  accent-color: var(--accent);
  width: 16px;
  height: 16px;
  vertical-align: middle;
}
.ext-settings :is(.ext-head, .ext-line, .ext-choices) {
  display: flex;
  gap: 10px;
  align-items: center;
}
.ext-settings .ext-line {
  margin: 20px 0 6px;
}
.ext-settings .ext-line input {
  flex: 1;
}
.ext-settings .ext-line select {
  width: auto;
  max-width: 42%;
}
.ext-settings .ext-head {
  margin: 0 0 6px;
}
.ext-settings .ext-choices {
  flex-wrap: wrap;
}
.ext-settings .ext-install {
  padding: 14px;
  margin: 14px 0;
  border-radius: 10px;
  background: var(--raised);
  display: grid;
  gap: 10px;
}
.ext-settings .ext-install legend {
  float: left;
  font-weight: 550;
  margin-bottom: 6px;
}
.ext-settings .ext-install label {
  display: grid;
  gap: 5px;
  font-size: 13px;
}
.ext-settings .ext-color,
.ext-settings .ext-color:hover:not(:disabled),
.ext-settings form button[type='submit'] {
  background: var(--accent);
  color: white;
  border-color: transparent;
  font-weight: 500;
  justify-self: start;
}
.ext-settings .ext-color:hover:not(:disabled) {
  filter: brightness(0.95);
}
.ext-settings .ext-danger,
.ext-settings [role='alert'] {
  color: var(--affine-v2-input-border-error, #c64a4a);
}
.ext-settings article {
  border-bottom: 1px solid var(--line);
  padding: 14px 0;
}
.ext-settings .ext-summary {
  display: flex;
  gap: 12px;
  align-items: center;
}
.ext-settings .ext-summary > button:first-child {
  flex: 1;
  min-width: 0;
  border: none;
  display: flex;
  text-align: start;
  gap: 12px;
  padding: 4px;
  margin: -4px;
  background: none;
}
.ext-settings .ext-summary > button:first-child:hover strong {
  color: var(--accent);
}
.ext-settings .ext-info {
  flex: 1;
  min-width: 0;
}
.ext-settings .ext-info strong {
  font-size: 14px;
  font-weight: 550;
  display: block;
}
.ext-settings .ext-info strong small {
  font-size: 12px;
  font-weight: 400;
  margin-inline-start: 4px;
}
.ext-settings .ext-info > small {
  display: block;
  line-height: 1.45;
  margin-top: 3px;
}
.ext-settings .ext-symbol {
  display: grid;
  place-items: center;
  width: 36px;
  height: 36px;
  border-radius: 10px;
  background: var(--raised);
  color: var(--muted);
  flex: none;
}
.ext-settings [data-enabled='true'] .ext-symbol {
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}
.ext-settings .ext-summary .ext-more {
  border: none;
  padding: 3px;
  width: 28px;
  color: var(--muted);
  flex: none;
}
.ext-settings .ext-more[aria-expanded='true'] svg {
  transform: rotate(90deg);
}
.ext-settings .ext-switch {
  border: none;
  min-width: 36px;
  padding: 0;
  background: none !important;
  height: 36px;
}
.ext-settings .ext-switch span {
  display: block;
  width: 34px;
  height: 20px;
  border-radius: 16px;
  background: #90949b7a;
  padding: 2px;
  box-sizing: border-box;
}
.ext-settings .ext-switch span::before {
  content: '';
  display: block;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: white;
  box-shadow: 0 1px 3px #0002;
}
.ext-settings .ext-switch[aria-pressed='true'] span {
  background: var(--accent);
}
.ext-settings .ext-switch[aria-pressed='true'] span::before {
  margin-inline-start: auto;
}
.ext-settings .ext-details {
  margin: 12px 0 0 48px;
  display: grid;
  gap: 10px;
}
.ext-settings .ext-details b {
  font-weight: 500;
  color: var(--affine-v2-text-primary, inherit);
}
.ext-settings .ext-details code {
  font-size: 12px;
  color: var(--muted);
}
.ext-settings .ext-command {
  display: flex;
  gap: 12px;
  justify-content: space-between;
  align-items: center;
  font-size: 13px;
}
.ext-settings .ext-command kbd {
  color: var(--muted);
  white-space: nowrap;
  font: 12px var(--affine-font-code-family, monospace);
}
.ext-settings .ext-caption {
  font-size: 12px;
  padding-top: 10px;
  color: var(--muted);
}
.ext-settings .ext-empty {
  padding: 32px 0;
  text-align: center;
}
.ext-settings .ext-help {
  display: grid;
  gap: 4px;
  padding-top: 18px;
}
.ext-settings .ext-help small {
  font-size: 12px;
}
@media (max-width: 640px) {
  .ext-settings {
    padding: 14px;
    max-width: 100%;
    overflow: visible;
  }
  .ext-settings h3 {
    font-size: 16px;
  }
  .ext-settings .ext-details {
    margin-inline-start: 0;
  }
  .ext-settings :is(input:not([type='checkbox']), textarea, select) {
    font-size: 16px;
  }
  .ext-settings button {
    min-height: 40px;
  }
  .ext-settings .ext-summary {
    gap: 6px;
  }
  .ext-settings .ext-symbol {
    width: 32px;
    height: 32px;
  }
  .ext-settings .ext-line {
    margin-top: 12px;
  }
}
`;
