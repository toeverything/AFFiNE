import { I18n } from '@affine/i18n';

import { csvImportByteLimit, importSpreadsheetCsv } from './csv';
import type { SheetMap } from './model';

export function openCsvPaste(
  host: HTMLElement,
  map: SheetMap,
  onImport: (count: number) => void
) {
  const dialog = document.createElement('dialog');
  dialog.className = 'spreadsheet-chart-dialog spreadsheet-csv-paste';
  dialog.setAttribute('aria-label', I18n['com.affine.spreadsheet.csv.paste']());
  const title = document.createElement('h2');
  title.textContent = I18n['com.affine.spreadsheet.csv.paste']();
  const form = document.createElement('form');
  const label = document.createElement('label');
  label.append(I18n['com.affine.spreadsheet.csv.input']());
  const input = document.createElement('textarea');
  input.rows = 6;
  input.required = true;
  input.autofocus = true;
  input.spellcheck = false;
  input.placeholder = I18n['com.affine.spreadsheet.csv.placeholder']();
  label.append(input);
  const hint = document.createElement('p');
  hint.textContent = I18n['com.affine.spreadsheet.csv.replace']();
  const actions = document.createElement('div');
  actions.className = 'spreadsheet-chart-toolbar';
  const sample = document.createElement('button');
  sample.type = 'button';
  sample.className = 'spreadsheet-action';
  sample.textContent = I18n['com.affine.spreadsheet.csv.load-example']();
  sample.onclick = () => {
    input.value = I18n['com.affine.spreadsheet.csv.example']();
    input.setCustomValidity('');
    input.focus();
  };
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.className = 'spreadsheet-action';
  cancel.textContent = I18n['Cancel']();
  cancel.onclick = () => dialog.close();
  const submit = document.createElement('button');
  submit.type = 'submit';
  submit.className = 'spreadsheet-action spreadsheet-primary-action';
  submit.textContent = I18n['com.affine.spreadsheet.csv.confirm']();
  input.oninput = () => input.setCustomValidity('');
  form.onsubmit = event => {
    event.preventDefault();
    try {
      if (!input.value.trim())
        throw new Error(I18n['com.affine.spreadsheet.csv.required']());
      if (new Blob([input.value]).size > csvImportByteLimit)
        throw new Error(I18n['com.affine.spreadsheet.csv.too-large']());
      const count = importSpreadsheetCsv(map, input.value);
      onImport(count);
      dialog.close();
    } catch (error) {
      input.setCustomValidity(
        error instanceof Error
          ? error.message
          : I18n['com.affine.spreadsheet.csv.import-error']()
      );
      input.reportValidity();
    }
  };
  actions.append(sample, cancel, submit);
  form.append(label, hint, actions);
  dialog.append(title, form);
  dialog.addEventListener('close', () => dialog.remove(), { once: true });
  host.append(dialog);
  dialog.showModal();
}
