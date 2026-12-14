import { I18n } from '@affine/i18n';

import { completeFormula, formulaCompletions } from './model';

let listSequence = 0;

export function mountFormulaCompletion(
  surface: HTMLElement,
  input: HTMLInputElement
) {
  const list = document.createElement('div');
  list.className = 'spreadsheet-suggestions';
  list.id = `spreadsheet-formulas-${++listSequence}`;
  list.setAttribute('role', 'listbox');
  list.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.formula.list']()
  );
  list.hidden = true;
  surface.append(list);
  input.setAttribute('role', 'combobox');
  input.setAttribute('aria-autocomplete', 'list');
  input.setAttribute('aria-controls', list.id);
  let suggestions: ReturnType<typeof formulaCompletions> = [];
  let active = 0;
  let navigating = false;

  function activate(index: number) {
    active = index;
    [...list.children].forEach((item, position) =>
      item.setAttribute('aria-selected', String(position === index))
    );
    input.setAttribute('aria-activedescendant', `${list.id}-${index}`);
  }

  function hide() {
    list.hidden = true;
    navigating = false;
    input.setAttribute('aria-expanded', 'false');
    input.removeAttribute('aria-activedescendant');
  }

  function choose(index: number) {
    const option = suggestions[index];
    const cursor = input.selectionStart ?? input.value.length;
    if (
      !option ||
      input.selectionEnd !== cursor ||
      !formulaCompletions(input.value, cursor).some(
        item => item.name === option.name
      )
    ) {
      hide();
      return false;
    }
    const complete = completeFormula(input.value, cursor, option.name);
    input.value = complete.value;
    input.setSelectionRange(complete.cursor, complete.cursor);
    input.dispatchEvent(new Event('input', { bubbles: true }));
    hide();
    return true;
  }

  function refresh() {
    const cursor = input.selectionStart ?? input.value.length;
    suggestions = formulaCompletions(input.value, cursor);
    if (!suggestions.length) {
      hide();
      return;
    }
    const bounds = surface.getBoundingClientRect();
    const rect = input.getBoundingClientRect();
    const scale =
      bounds.width > 0 && surface.offsetWidth > 0
        ? bounds.width / surface.offsetWidth
        : 1;
    const x = (rect.left - bounds.left) / scale;
    const y = (rect.bottom - bounds.top) / scale;
    list.style.left = `${Math.max(0, Math.min(x, surface.offsetWidth - 210))}px`;
    list.style.top = `${y}px`;
    list.replaceChildren(
      ...suggestions.map(({ name, label }, index) => {
        const row = document.createElement('button');
        row.type = 'button';
        row.tabIndex = -1;
        row.id = `${list.id}-${index}`;
        row.setAttribute('role', 'option');
        const code = document.createElement('strong');
        code.textContent = name;
        row.append(code, label);
        row.onpointerdown = event => event.preventDefault();
        row.onclick = () => choose(index);
        return row;
      })
    );
    list.hidden = false;
    input.setAttribute('aria-expanded', 'true');
    navigating = false;
    activate(0);
  }

  function onKeydown(event: KeyboardEvent) {
    if (list.hidden || event.isComposing) return;
    switch (event.key) {
      case 'Home':
      case 'End':
      case 'ArrowLeft':
      case 'ArrowRight':
        hide();
        break;
      case 'ArrowDown':
      case 'ArrowUp':
        event.preventDefault();
        event.stopImmediatePropagation();
        activate(
          navigating
            ? (active +
                (event.key === 'ArrowDown' ? 1 : -1) +
                suggestions.length) %
                suggestions.length
            : event.key === 'ArrowDown'
              ? 0
              : suggestions.length - 1
        );
        navigating = true;
        break;
      case 'Enter':
      case 'Tab':
        if (event.shiftKey || (event.key === 'Enter' && !navigating)) return;
        if (!choose(active)) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        break;
      case 'Escape':
        event.preventDefault();
        event.stopImmediatePropagation();
        hide();
        break;
    }
  }

  hide();
  input.addEventListener('input', refresh);
  input.addEventListener('blur', hide);
  input.addEventListener('click', refresh);
  input.addEventListener('keydown', onKeydown, true);

  return () => {
    input.removeEventListener('input', refresh);
    input.removeEventListener('blur', hide);
    input.removeEventListener('click', refresh);
    input.removeEventListener('keydown', onKeydown, true);
    list.remove();
  };
}
