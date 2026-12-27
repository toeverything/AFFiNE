function chooseFiles(accept, multiple) {
  return new Promise((resolve, reject) => {
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = accept;
    input.multiple = multiple;
    input.hidden = true;
    input.addEventListener(
      'cancel',
      () => {
        input.remove();
        resolve([]);
      },
      { once: true }
    );
    input.addEventListener(
      'change',
      () => {
        const files = Array.from(input.files);
        input.remove();
        resolve(files);
      },
      { once: true }
    );
    document.body.append(input);
    try {
      input.click();
    } catch (error) {
      input.remove();
      reject(error);
    }
  });
}

export async function pick_documents(accept, maxSize) {
  const files = await chooseFiles(accept, true);
  if (
    files.length > 128 ||
    files.reduce((size, file) => size + file.size, 0) > maxSize
  ) {
    throw new Error('Select up to 128 files totaling no more than 64 MB.');
  }
  return Promise.all(
    files.map(async file => ({
      name: file.name,
      bytes: new Uint8Array(await file.arrayBuffer()),
    }))
  );
}

// Picks one file and reads at most `maxBytes` of it, so a large file is never copied whole.
export async function pick_file_head(accept, maxBytes) {
  const [file] = await chooseFiles(accept, false);
  if (!file) return null;
  return {
    name: file.name,
    bytes: new Uint8Array(await file.slice(0, maxBytes).arrayBuffer()),
  };
}

function saveBlob(name, blob) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function download_document(name, mime, bytes) {
  saveBlob(name, new Blob([bytes], { type: mime }));
}

export function print_document(bytes) {
  const preview = window.open('', '_blank');
  if (!preview) throw new Error('Allow pop-ups to open the print preview.');
  preview.opener = null;
  preview.document.open();
  preview.document.write(new TextDecoder().decode(bytes));
  preview.document.close();
  void Promise.allSettled(
    Array.from(preview.document.images, image => image.decode())
  ).then(() => {
    preview.requestAnimationFrame(() => {
      preview.focus();
      preview.print();
    });
  });
}

export function download_document_png(name, bytes) {
  return new Promise((resolve, reject) => {
    const source = new DOMParser().parseFromString(
      new TextDecoder().decode(bytes),
      'text/html'
    );
    const width = 960;
    const xhtml = 'http://www.w3.org/1999/xhtml';
    const svg = 'http://www.w3.org/2000/svg';
    const frame = document.createElement('iframe');
    frame.title = 'Document export';
    frame.setAttribute('sandbox', 'allow-same-origin');
    frame.style.cssText = `position:fixed;top:0;left:-${width + 100}px;width:${width}px;height:1px;border:0`;
    frame.addEventListener(
      'load',
      () => {
        let content, height;
        try {
          const body = frame.contentDocument.body;
          height = Math.ceil(body.getBoundingClientRect().height + 64);
          if (height > 16000)
            throw new Error(
              'This document is too tall to export as one image.'
            );
          content = document.createElementNS(xhtml, 'div');
          content.style.cssText = `width:${width}px;height:${height}px;background:white;display:flow-root`;
          const style = document.createElementNS(xhtml, 'style');
          style.textContent = source
            .querySelector('style')
            .textContent.replaceAll('body', '.document-export');
          const page = document.createElementNS(xhtml, 'div');
          page.className = 'document-export';
          page.append(...Array.from(source.body.childNodes));
          content.append(style, page);
        } catch (error) {
          reject(error);
          return;
        } finally {
          frame.remove();
        }
        const wrapper = document.createElementNS(svg, 'svg');
        wrapper.setAttribute('width', width);
        wrapper.setAttribute('height', height);
        const foreign = document.createElementNS(svg, 'foreignObject');
        foreign.setAttribute('width', width);
        foreign.setAttribute('height', height);
        foreign.append(content);
        wrapper.append(foreign);
        const canvas = document.createElement('canvas');
        canvas.width = width;
        canvas.height = height;
        const image = new Image();
        image.onerror = () =>
          reject(new Error('Cannot render the document image.'));
        image.onload = () => {
          try {
            canvas.getContext('2d').drawImage(image, 0, 0);
            canvas.toBlob(blob => {
              if (!blob) {
                reject(new Error('Cannot save the document image.'));
                return;
              }
              saveBlob(name, blob);
              resolve();
            }, 'image/png');
          } catch (error) {
            reject(error);
          }
        };
        image.src =
          'data:image/svg+xml;charset=utf-8,' +
          encodeURIComponent(new XMLSerializer().serializeToString(wrapper));
      },
      { once: true }
    );
    frame.srcdoc = new TextDecoder().decode(bytes);
    document.body.append(frame);
  });
}
