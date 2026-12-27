const agreement = { name: 'ECDH', namedCurve: 'P-256' };

export function createCallbackKeyPair(subtle) {
  return subtle.generateKey(agreement, false, ['deriveKey']);
}

async function deriveCallbackKey(subtle, privateKey, jwk, use) {
  const publicKey = await subtle.importKey('jwk', jwk, agreement, false, []);
  return subtle.deriveKey(
    { name: 'ECDH', public: publicKey },
    privateKey,
    { name: 'AES-GCM', length: 256 },
    false,
    [use]
  );
}

function callbackCipher(id, receiver, iv) {
  return {
    name: 'AES-GCM',
    iv,
    additionalData: new TextEncoder().encode(JSON.stringify([id, receiver])),
  };
}

export async function sealCallback(crypto, frame, publicKeyJwk, contents) {
  const { subtle } = crypto;
  const pair = await createCallbackKeyPair(subtle);
  const key = await deriveCallbackKey(
    subtle,
    pair.privateKey,
    publicKeyJwk,
    'encrypt'
  );
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const epk = await subtle.exportKey('jwk', pair.publicKey);
  const ciphertext = await subtle.encrypt(
    callbackCipher(frame.id, frame.receiver, iv),
    key,
    new TextEncoder().encode(JSON.stringify(contents))
  );
  return { ...frame, epk, iv, ciphertext };
}

export async function openCallback(subtle, privateKey, frame) {
  const { id, receiver, epk, iv, ciphertext } = frame;
  const key = await deriveCallbackKey(subtle, privateKey, epk, 'decrypt');
  const bytes = await subtle.decrypt(
    callbackCipher(id, receiver, iv),
    key,
    ciphertext
  );
  return JSON.parse(new TextDecoder().decode(bytes));
}
