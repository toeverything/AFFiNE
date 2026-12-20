import { I18n } from '@affine/i18n';

import { assertSynchronous, type Lifetime } from './lifetime';
import { panelStyle } from './panel-style';

export function notify(message: string) {
  if (typeof document === 'undefined' || !document.body) {
    console.warn(message);
    return;
  }
  const toast = document.createElement('aside');
  toast.setAttribute('role', 'status');
  toast.style.cssText =
    'position:fixed;inset:auto 1rem 1rem auto;max-width:28rem;z-index:2147483647;padding:12px 16px;border-radius:8px;background:#23252a;color:white;white-space:pre-wrap';
  toast.textContent = message;
  (
    document.querySelector('dialog.affine-ext-panel[open]:last-of-type') ??
    document.body
  ).append(toast);
  setTimeout(() => toast.remove(), 6000);
}

export function ui(
  lifetime: Lifetime,
  anchor?: (blockId: string) => HTMLElement | undefined
) {
  function injectStyle(css: string) {
    lifetime.assertActive();
    const style = document.createElement('style');
    style.textContent = css;
    document.head.append(style);
    return lifetime.add(() => style.remove());
  }
  function createSandbox() {
    lifetime.assertActive();
    const frame = document.createElement('iframe');
    frame.sandbox.add('allow-scripts');
    const channel = new MessageChannel();
    frame.addEventListener(
      'load',
      () =>
        frame.contentWindow?.postMessage({ type: 'connect' }, '*', [
          channel.port2,
        ]),
      { once: true }
    );
    const cleanup = lifetime.add(() => {
      frame.remove();
      channel.port1.close();
      channel.port2.close();
    });
    return { frame, port: channel.port1, dispose: cleanup.dispose };
  }
  function openPanel(
    title: string,
    mount: (el: HTMLElement) => { dispose(): void },
    options?: { blockId?: string; width?: number }
  ) {
    lifetime.assertActive();
    const dialog = document.createElement('dialog');
    const style = document.createElement('style');
    const header = document.createElement('div');
    const body = document.createElement('div');
    const heading = document.createElement('h3');
    const close = document.createElement('button');
    style.textContent = panelStyle;
    dialog.className = 'affine-ext-panel';
    if (options?.width && Number.isFinite(options.width)) {
      dialog.style.setProperty(
        '--panel-width',
        `${Math.max(260, options.width)}px`
      );
    }
    dialog.setAttribute('aria-label', title);
    header.className = 'ext-heading';
    body.className = 'ext-content';
    heading.textContent = title;
    close.className = 'ext-close';
    close.textContent = I18n['com.affine.plugins.close']();
    header.append(heading, close);
    dialog.append(style, header, body);
    document.body.append(dialog);
    let content: { dispose(): void } | undefined;
    let observer: ResizeObserver | undefined;
    const source = options?.blockId && anchor?.(options.blockId);
    const layout = () => {
      if (!source || !dialog.open) {
        return;
      }
      if (!source.isConnected) {
        dialog.close();
        return;
      }
      if (window.innerWidth <= 640) {
        dialog.classList.remove('ext-anchored');
        return;
      }
      const box = source.getBoundingClientRect();
      const below = window.innerHeight - box.bottom - 20;
      const above = box.top - 20;
      if (
        Math.max(above, below) < 225 ||
        box.bottom < 0 ||
        box.top > innerHeight
      ) {
        dialog.classList.remove('ext-anchored');
        return;
      }
      const down = below >= 380 || below >= above;
      dialog.classList.add('ext-anchored');
      dialog.style.setProperty(
        '--panel-left',
        `${Math.max(12, Math.min(box.left, innerWidth - dialog.offsetWidth - 12))}px`
      );
      dialog.style.setProperty(
        '--panel-top',
        down ? `${box.bottom + 8}px` : 'auto'
      );
      dialog.style.setProperty(
        '--panel-bottom',
        down ? 'auto' : `${innerHeight - box.top + 8}px`
      );
      dialog.style.setProperty(
        '--panel-space',
        `${Math.floor(down ? below : above)}px`
      );
    };
    const panel = lifetime.add(() => {
      observer?.disconnect();
      window.removeEventListener('resize', layout);
      if (dialog.open) {
        dialog.close();
      }
      dialog.remove();
      return content?.dispose();
    });
    close.onclick = () => dialog.close();
    dialog.addEventListener('click', event => {
      if (event.target !== dialog) {
        return;
      }
      const { left, right, top, bottom } = dialog.getBoundingClientRect();
      if (
        event.clientX < left ||
        event.clientX > right ||
        event.clientY < top ||
        event.clientY > bottom
      ) {
        dialog.close();
      }
    });
    dialog.onclose = panel.dispose;
    try {
      const mounted = mount(body);
      assertSynchronous(mounted, 'Panel mount');
      content = mounted;
      dialog.showModal();
      if (source) {
        observer = new ResizeObserver(layout);
        observer.observe(dialog);
        observer.observe(source);
        window.addEventListener('resize', layout);
        layout();
      }
    } catch (err) {
      panel.dispose();
      throw err;
    }
    return panel;
  }
  const quickPick = (options: string[]) =>
    new Promise<string | undefined>(resolve => {
      const panel = openPanel(I18n['com.affine.plugins.choose'](), el => {
        const list = document.createElement('div');
        list.className = 'ext-options';
        list.onkeydown = event => {
          if (
            event.isComposing ||
            !['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)
          ) {
            return;
          }
          const visible = [
            ...list.querySelectorAll<HTMLButtonElement>('button:not([hidden])'),
          ];
          const index = visible.indexOf(event.target as HTMLButtonElement);
          if (index < 0) {
            return;
          }
          event.preventDefault();
          const next =
            event.key === 'Home'
              ? 0
              : event.key === 'End'
                ? visible.length - 1
                : index + (event.key === 'ArrowUp' ? -1 : 1);
          if (
            next < 0 &&
            list.previousElementSibling instanceof HTMLInputElement
          ) {
            list.previousElementSibling.focus();
          } else {
            visible[(next + visible.length) % visible.length].focus();
          }
        };
        const empty = document.createElement('div');
        empty.className = 'ext-empty';
        empty.textContent = I18n['com.affine.plugins.no-matches']();
        empty.hidden = options.length > 0;
        if (options.length > 5) {
          const search = document.createElement('input');
          search.type = 'search';
          search.className = 'ext-field';
          search.autofocus = true;
          search.placeholder = I18n['com.affine.plugins.search-options']();
          search.setAttribute(
            'aria-label',
            I18n['com.affine.plugins.filter-options']()
          );
          search.oninput = () => {
            const term = search.value.trim().toLocaleLowerCase();
            let count = 0;
            for (const button of list.querySelectorAll('button')) {
              button.hidden = !button.textContent
                .toLocaleLowerCase()
                .includes(term);
              if (!button.hidden) {
                count++;
              }
            }
            empty.hidden = count > 0;
          };
          search.onkeydown = event => {
            if (event.isComposing) {
              return;
            }
            const first = list.querySelector<HTMLButtonElement>(
              'button:not([hidden])'
            );
            if (event.key === 'Enter') {
              // A selection may immediately focus another dialog's form. Do
              // not let this keypress submit the newly opened prompt too.
              event.preventDefault();
              first?.click();
            }
            if (event.key === 'ArrowDown' && first) {
              event.preventDefault();
              first.focus();
            }
          };
          el.append(search);
        }
        for (const value of options) {
          const button = document.createElement('button');
          button.autofocus = !list.childElementCount && options.length <= 5;
          const split = value.lastIndexOf(' · ');
          if (split > 0) {
            const detail = document.createElement('small');
            detail.textContent = value.slice(split + 3);
            button.append(value.slice(0, split), detail);
            button.setAttribute('aria-label', value);
          } else {
            button.textContent = value;
          }
          button.onclick = () => {
            resolve(value);
            panel.dispose();
          };
          list.append(button);
        }
        el.append(list, empty);
        return { dispose: () => resolve(undefined) };
      });
    });
  return {
    input: (label: string, initial = '') =>
      new Promise<string | null>(resolve => {
        const panel = openPanel(label, el => {
          const form = document.createElement('form');
          const field = document.createElement('input');
          field.className = 'ext-field';
          field.value = initial;
          field.autofocus = true;
          field.setAttribute('aria-label', label);
          const submit = document.createElement('button');
          submit.className = 'ext-accept';
          submit.textContent = I18n['com.affine.plugins.ok']();
          const cancel = document.createElement('button');
          cancel.type = 'button';
          cancel.textContent = I18n.Cancel();
          cancel.onclick = () => panel.dispose();
          form.onsubmit = event => {
            event.preventDefault();
            resolve(field.value);
            panel.dispose();
          };
          const footer = document.createElement('div');
          footer.className = 'ext-footer';
          footer.append(cancel, submit);
          form.append(field, footer);
          el.append(form);
          return { dispose: () => resolve(null) };
        });
      }),
    notify(message: string) {
      lifetime.assertActive();
      notify(message);
    },
    injectStyle,
    openPanel,
    quickPick,
    createSandbox,
    async confirm(message: string) {
      lifetime.assertActive();
      return window.confirm(message);
    },
  };
}
