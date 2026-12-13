import { csvImportByteLimit, importSpreadsheetCsv } from './csv';
import type { SheetMap } from './model';

export function openCsvPaste(
  host: HTMLElement,
  map: SheetMap,
  onImport: (count: number) => void
) {
  const dialog = document.createElement('dialog');
  dialog.className = 'spreadsheet-chart-dialog spreadsheet-csv-paste';
  dialog.setAttribute('aria-label', 'Coller des données');
  const title = document.createElement('h2');
  title.textContent = 'Coller des données';
  const form = document.createElement('form');
  const label = document.createElement('label');
  label.append('Données à importer');
  const input = document.createElement('textarea');
  input.rows = 6;
  input.required = true;
  input.autofocus = true;
  input.spellcheck = false;
  input.placeholder = 'Colle deux colonnes depuis un tableur ou du texte CSV.';
  label.append(input);
  const hint = document.createElement('p');
  hint.textContent =
    'L’import commence en A1 et remplace les cellules couvertes par les données.';
  const actions = document.createElement('div');
  actions.className = 'spreadsheet-chart-toolbar';
  const sample = document.createElement('button');
  sample.type = 'button';
  sample.className = 'spreadsheet-action';
  sample.textContent = 'Charger l’exemple';
  sample.onclick = () => {
    input.value = 'Mois;Ventes\nJanvier;12\nFévrier;24\nMars;21';
    input.setCustomValidity('');
    input.focus();
  };
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.className = 'spreadsheet-action';
  cancel.textContent = 'Annuler';
  cancel.onclick = () => dialog.close();
  const submit = document.createElement('button');
  submit.type = 'submit';
  submit.className = 'spreadsheet-action spreadsheet-primary-action';
  submit.textContent = 'Importer en A1';
  input.oninput = () => input.setCustomValidity('');
  form.onsubmit = event => {
    event.preventDefault();
    try {
      if (!input.value.trim())
        throw new Error('Ajoute des données à importer.');
      if (new Blob([input.value]).size > csvImportByteLimit)
        throw new Error('Les données dépassent 10 Mo.');
      const count = importSpreadsheetCsv(map, input.value);
      onImport(count);
      dialog.close();
    } catch (error) {
      input.setCustomValidity(
        error instanceof Error ? error.message : 'Import impossible.'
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
