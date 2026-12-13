import { I18n } from '@affine/i18n';
import {
  BoldIcon,
  ColorPanelIcon,
  ItalicIcon,
  ResetIcon,
  StrikeThroughIcon,
  TextAlignCenterIcon,
  TextAlignLeftIcon,
  TextAlignRightIcon,
  TextColorIcon,
  UnderLineIcon,
} from '@blocksuite/icons/lit';
import { render, type TemplateResult } from 'lit';

import { cellStyle, clearCellStyle, setCellStyle } from './format';
import type { SheetMap } from './model';

export function mountFormatToolbar(
  map: SheetMap,
  address: () => string,
  currentCell: () => HTMLElement | undefined,
  viewport: HTMLElement
) {
  const toolbar = document.createElement('editor-toolbar');
  toolbar.className = 'spreadsheet-format-toolbar';
  toolbar.setAttribute('role', 'toolbar');
  toolbar.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.format.toolbar']()
  );
  toolbar.hidden = true;

  function button(label: string, icon: TemplateResult, action: () => void) {
    const node = document.createElement('editor-icon-button');
    node.setAttribute('role', 'button');
    node.setAttribute('aria-label', label);
    node.tabIndex = 0;
    node.tooltip = label;
    node.iconContainerPadding = 6;
    node.onclick = action;
    node.onkeydown = event => {
      if (event.key === ' ') {
        event.preventDefault();
        node.click();
      }
    };
    render(icon, node);
    toolbar.append(node);
    return node;
  }

  const marks = [
    {
      style: 'bold',
      label: I18n['com.affine.spreadsheet.format.bold'](),
      icon: BoldIcon(),
    },
    {
      style: 'italic',
      label: I18n['com.affine.spreadsheet.format.italic'](),
      icon: ItalicIcon(),
    },
    {
      style: 'strike',
      label: I18n['com.affine.spreadsheet.format.strike'](),
      icon: StrikeThroughIcon(),
    },
    {
      style: 'underline',
      label: I18n['com.affine.spreadsheet.format.underline'](),
      icon: UnderLineIcon(),
    },
  ] as const;
  const markButtons = marks.map(({ style, label, icon }) => ({
    style,
    node: button(label, icon, () => {
      const cell = address();
      setCellStyle(map, cell, style, cellStyle(map, cell, style) ? '' : '1');
    }),
  }));
  toolbar.append(document.createElement('editor-toolbar-separator'));

  const alignment = [
    {
      value: 'left',
      label: I18n['com.affine.spreadsheet.format.left'](),
      icon: TextAlignLeftIcon(),
    },
    {
      value: 'center',
      label: I18n['com.affine.spreadsheet.format.center'](),
      icon: TextAlignCenterIcon(),
    },
    {
      value: 'right',
      label: I18n['com.affine.spreadsheet.format.right'](),
      icon: TextAlignRightIcon(),
    },
  ].map(({ value, label, icon }) => ({
    value,
    node: button(label, icon, () =>
      setCellStyle(map, address(), 'align', value)
    ),
  }));
  toolbar.append(document.createElement('editor-toolbar-separator'));

  const colors = [
    {
      style: 'color',
      label: I18n['com.affine.spreadsheet.format.text-color'](),
      fallback: '#202124',
      icon: TextColorIcon(),
    },
    {
      style: 'background',
      label: I18n['com.affine.spreadsheet.format.background'](),
      fallback: '#ffffff',
      icon: ColorPanelIcon(),
    },
  ] as const;
  const colorInputs = colors.map(({ style, label, fallback, icon }) => {
    const input = document.createElement('input');
    input.type = 'color';
    input.className = 'spreadsheet-format-color';
    input.tabIndex = -1;
    input.setAttribute('aria-label', label);
    input.onchange = () => setCellStyle(map, address(), style, input.value);
    const trigger = button(label, icon, () => input.click());
    trigger.append(input);
    input.onclick = event => event.stopPropagation();
    return { input, style, fallback };
  });
  button(I18n['com.affine.spreadsheet.format.clear'](), ResetIcon(), () =>
    clearCellStyle(map, address())
  );

  function position() {
    if (toolbar.hidden) return;
    const rect = currentCell()?.getBoundingClientRect();
    const clip = viewport.getBoundingClientRect();
    if (
      !rect ||
      rect.right < clip.left ||
      rect.left > clip.right ||
      rect.bottom < clip.top ||
      rect.top > clip.bottom
    ) {
      hide();
      return;
    }
    const width = toolbar.offsetWidth;
    const height = toolbar.offsetHeight;
    const left = rect.left + rect.width / 2 - width / 2;
    const top = rect.top - height - 6;
    toolbar.style.left = `${Math.max(8, Math.min(window.innerWidth - width - 8, left))}px`;
    toolbar.style.top = `${top < 8 ? rect.bottom + 6 : top}px`;
  }

  function refresh() {
    const cell = address();
    for (const { node, style } of markButtons) {
      const active = !!cellStyle(map, cell, style);
      node.toggleAttribute('active', active);
      node.setAttribute('aria-pressed', String(active));
    }
    for (const { node, value } of alignment) {
      const active = (cellStyle(map, cell, 'align') || 'left') === value;
      node.toggleAttribute('active', active);
      node.setAttribute('aria-pressed', String(active));
    }
    for (const { input, style, fallback } of colorInputs)
      input.value = cellStyle(map, cell, style) || fallback;
    position();
  }

  function hide() {
    toolbar.hidden = true;
  }

  function handleOutside(event: PointerEvent) {
    if (event.target instanceof Node && !toolbar.contains(event.target)) hide();
  }

  function handleEscape(event: KeyboardEvent) {
    if (event.key === 'Escape' && !toolbar.hidden) {
      if (toolbar.contains(document.activeElement))
        currentCell()?.focus({ preventScroll: true });
      hide();
    }
  }

  document.addEventListener('pointerdown', handleOutside, true);
  document.addEventListener('keydown', handleEscape);
  document.addEventListener('scroll', position, true);
  window.addEventListener('resize', position);
  return {
    refresh,
    show(focus = false) {
      if (!toolbar.isConnected) document.body.append(toolbar);
      toolbar.hidden = false;
      refresh();
      if (focus && !toolbar.hidden)
        markButtons[0].node.focus({ preventScroll: true });
    },
    hide,
    dispose() {
      document.removeEventListener('pointerdown', handleOutside, true);
      document.removeEventListener('keydown', handleEscape);
      document.removeEventListener('scroll', position, true);
      window.removeEventListener('resize', position);
      toolbar.remove();
    },
  };
}
