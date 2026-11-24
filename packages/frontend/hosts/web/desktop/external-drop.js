const MAX_FILES = 20;
const MIB = 1024 * 1024;

function isExternal(transfer) {
  return (
    Array.from(transfer?.types ?? []).some(
      type => type === 'Files' || type === 'text/uri-list'
    ) || Array.from(transfer?.items ?? []).some(item => item.kind === 'file')
  );
}

function urlsFromTransfer(transfer) {
  const urls = new Set();
  for (const line of transfer.getData('text/uri-list').split(/\r?\n/)) {
    const entry = line.trim();
    if (!/^https?:\/\//i.test(entry)) continue;
    try {
      urls.add(new URL(entry).href);
    } catch {
      // Skip entries that are not valid URLs.
    }
    if (urls.size === MAX_FILES) break;
  }
  return [...urls];
}

function fileLimit(file) {
  const image =
    /^image\/(png|jpe?g|pjpeg|webp|gif|bmp|x-ms-bmp)$/i.test(file.type) ||
    /\.(png|jpe?g|gif|webp|bmp)$/i.test(file.name);
  return (image ? 32 : 64) * MIB;
}

// The canvas backing store is in device pixels. Its layout size stays in window pixels.
function dropPoint(doc, event) {
  const canvas = doc.querySelector('canvas');
  if (!canvas) return null;
  const rect = canvas.getBoundingClientRect();
  if (rect.width === 0 || rect.height === 0) return null;
  return [
    ((event.clientX - rect.left) * canvas.clientWidth) / rect.width,
    ((event.clientY - rect.top) * canvas.clientHeight) / rect.height,
  ];
}

export function installDesktopExternalDrop(wasm, preview, win) {
  if (!win.document || typeof wasm.web_external_drop_begin !== 'function')
    return;
  const doc = win.document;
  let hovering = false;
  let aborted = false;
  let reading = null;

  function setHover(active) {
    if (hovering === active) return;
    hovering = active;
    preview.setExternalDragShield(active);
  }

  function cancel() {
    if (hovering || reading !== null) wasm.web_external_drop_cancel();
    reading = null;
    setHover(false);
  }

  function endDrag() {
    aborted = false;
    cancel();
  }

  function onHover(event) {
    const transfer = event.dataTransfer;
    if (!isExternal(transfer)) return;
    if (aborted) return;
    if (!hovering && reading !== null) cancel();
    // The protected drag data store reports types here. The payload is available at drop.
    event.preventDefault();
    setHover(true);
    const point = dropPoint(doc, event);
    transfer.dropEffect =
      point && wasm.web_external_drop_hover(...point) ? 'copy' : 'none';
  }

  function onLeave(event) {
    if (!hovering && !aborted) return;
    // Moving onto the shield or another child also sends dragleave.
    if (
      !event.relatedTarget &&
      (event.clientX <= 0 ||
        event.clientY <= 0 ||
        event.clientX >= win.innerWidth ||
        event.clientY >= win.innerHeight)
    ) {
      endDrag();
    }
  }

  async function onDrop(event) {
    const transfer = event.dataTransfer;
    if (!transfer || (!isExternal(transfer) && !hovering)) return;
    event.preventDefault();
    if (aborted) {
      endDrag();
      return;
    }
    cancel();
    const point = dropPoint(doc, event);
    const token = point ? wasm.web_external_drop_begin(...point) : undefined;
    if (token === undefined) return;
    reading = token;
    // Snapshot the protected data before awaiting the first read.
    const files = Array.from(transfer.files);
    const urls = urlsFromTransfer(transfer);
    let rejected = Math.max(0, files.length - MAX_FILES);
    try {
      for (const file of files.slice(0, MAX_FILES)) {
        if (file.size === 0 || file.size > fileLimit(file)) {
          rejected++;
          continue;
        }
        let buffer;
        try {
          buffer = await file.arrayBuffer();
        } catch {
          if (reading !== token) return;
          rejected++;
          continue;
        }
        if (reading !== token) return;
        if (
          !wasm.web_external_drop_file(
            token,
            file.name,
            file.type,
            new Uint8Array(buffer)
          )
        ) {
          return;
        }
      }
      if (reading === token)
        wasm.web_external_drop_finish(token, urls, rejected);
    } finally {
      if (reading === token) cancel();
    }
  }

  const events = {
    dragenter: onHover,
    dragover: onHover,
    dragleave: onLeave,
    drop: onDrop,
    dragend: endDrag,
    blur: endDrag,
    pagehide: endDrag,
    keydown: event => {
      if (event.key === 'Escape' && (hovering || reading !== null)) {
        if (hovering) aborted = true;
        cancel();
      }
    },
  };
  for (const [name, handler] of Object.entries(events)) {
    win.addEventListener(name, handler, true);
  }
}
