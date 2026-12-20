// Capacitor custom origins do not consistently support CacheStorage.
async function offline(url: string, save?: Response | 404 | 410) {
  const body = save instanceof Response ? await save.blob() : save;
  return new Promise<Response | undefined>((resolve, reject) => {
    const request = indexedDB.open('affine-plugins-v1', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('files');
    request.onerror = () => reject(request.error);
    request.onsuccess = () => {
      const db = request.result;
      const tx = db.transaction('files', body ? 'readwrite' : 'readonly');
      const files = tx.objectStore('files');
      const job = body ? files.put(body, url) : files.get(url);
      tx.oncomplete = () => {
        db.close();
        const value = job.result;
        if (value === 404 || value === 410) {
          resolve(new Response(null, { status: value }));
        } else {
          resolve(value instanceof Blob ? new Response(value) : undefined);
        }
      };
      tx.onabort = () => {
        db.close();
        reject(tx.error);
      };
    };
  });
}

async function checked(response: Response, hash?: string) {
  if (hash) {
    const bytes = await crypto.subtle.digest(
      'SHA-256',
      await response.clone().arrayBuffer()
    );
    if (
      Array.from(new Uint8Array(bytes), n =>
        n.toString(16).padStart(2, '0')
      ).join('') !== hash
    ) {
      throw new Error('Plugin asset integrity mismatch');
    }
  }
  return response;
}

export async function resource(url: string, cache: boolean, hash?: string) {
  const cacheKey = hash ? `${url}#sha256=${hash}` : url;
  // A verified, content-addressed asset does not need a fresh network
  // round trip. The catalog itself is still fetched on every online boot.
  if (cache && hash) {
    const saved = await offline(cacheKey).catch(() => undefined);
    if (saved?.ok) {
      const valid = await checked(saved, hash).catch(() => undefined);
      if (valid) {
        return valid;
      }
    }
  }
  let response: Response;
  try {
    response = await fetch(url, {
      signal: AbortSignal.timeout(3500),
      redirect: 'error',
      cache: 'no-store',
      credentials: 'omit',
    });
  } catch (err) {
    const cached = cache && (await offline(cacheKey));
    if (cached) {
      return checked(cached, hash);
    }
    throw err;
  }
  if (response.ok) {
    await checked(response, hash);
    if (cache) {
      await offline(cacheKey, response.clone()).catch(console.warn);
    }
  } else if (
    cache &&
    !hash &&
    (response.status === 404 || response.status === 410)
  ) {
    // A withdrawn resource must stay withdrawn on the next offline boot.
    // Transient server errors leave the last known response intact.
    await offline(cacheKey, response.status);
  }
  return response;
}
