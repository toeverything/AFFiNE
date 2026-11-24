// @ts-check

const ALLOWED_STUB_IMPORT_MODULES = new Set([
  '__wbindgen_placeholder__',
  '__wbindgen_externref_xform__',
]);

/**
 * Builds stub imports strictly for unused `wasm-bindgen` placeholder entries
 * so the scalar worker exports run directly under `WebAssembly.instantiate`
 * without `wasm-bindgen-cli`. Any unexpected external host import module throws
 * immediately instead of silently returning `0`.
 *
 * @param {WebAssembly.Module} mod
 * @returns {WebAssembly.Imports}
 */
export function buildStubImports(mod) {
  /** @type {Record<string, Record<string, WebAssembly.ImportValue>>} */
  const imports = {};
  for (const desc of WebAssembly.Module.imports(mod)) {
    if (!ALLOWED_STUB_IMPORT_MODULES.has(desc.module)) {
      throw new Error(`Unexpected wasm import: ${desc.module}.${desc.name}`);
    }
    if (!imports[desc.module]) {
      imports[desc.module] = {};
    }
    if (desc.kind === 'function') {
      imports[desc.module][desc.name] = () => 0;
    } else if (desc.kind === 'global') {
      imports[desc.module][desc.name] = 0;
    }
  }
  return imports;
}

/**
 * Resolves a raw scalar export from `instance.exports`, matching either the
 * exact name or `wasm-bindgen`'s hashed export `<name>_<hex>` (never matching
 * `__wbindgen_describe_*` metadata exports).
 *
 * @param {Record<string, unknown>} rawExports
 * @param {string} baseName
 * @param {string} [label='Wasm']
 * @returns {Function}
 */
export function resolveWasmExport(rawExports, baseName, label = 'Wasm') {
  if (typeof rawExports[baseName] === 'function') {
    return /** @type {Function} */ (rawExports[baseName]);
  }
  const prefix = `${baseName}_`;
  for (const [key, value] of Object.entries(rawExports)) {
    if (key.startsWith(prefix) && typeof value === 'function') {
      return value;
    }
  }
  throw new Error(`${label} wasm missing required export: ${baseName}`);
}

/**
 * @typedef {Object} WorkerAbi
 * @property {WebAssembly.Memory} memory
 * @property {Function} prepare
 * @property {Function} invoke
 * @property {Function} outputPtr
 */

/**
 * Binds the four exports of the preview worker linear-memory ABI: `memory`,
 * `prepare(len) -> ptr`, `invoke() -> len`, and `output_ptr() -> ptr`.
 *
 * @param {Record<string, unknown>} rawExports
 * @param {string} [label='Worker']
 * @returns {WorkerAbi}
 */
export function bindWorkerAbi(rawExports, label = 'Worker') {
  const memory = rawExports.memory;
  if (!(memory instanceof WebAssembly.Memory)) {
    throw new Error(`${label} wasm missing required export: memory`);
  }
  return {
    memory,
    prepare: resolveWasmExport(rawExports, 'prepare', label),
    invoke: resolveWasmExport(rawExports, 'invoke', label),
    outputPtr: resolveWasmExport(rawExports, 'output_ptr', label),
  };
}

/**
 * Returns a view of `len` bytes at the wasm32 address `ptr`. Reads
 * `memory.buffer` again on every call because any export call can grow the
 * memory and detach the previous buffer.
 *
 * @param {WebAssembly.Memory} memory
 * @param {number} ptr
 * @param {number} len
 * @returns {Uint8Array}
 */
function linearView(memory, ptr, len) {
  const buffer = memory.buffer;
  const start = ptr >>> 0;
  const size = len >>> 0;
  if (start > buffer.byteLength || size > buffer.byteLength - start) {
    throw new Error(
      `Worker wasm range ${start}+${size} is outside its ${buffer.byteLength} B memory`
    );
  }
  return new Uint8Array(buffer, start, size);
}

/**
 * Writes the request frame `[opcode, ...parts]` into worker linear memory,
 * runs it, and returns the response frame (`[0x01, ...ok]` or
 * `[0x00, ...utf8Err]`).
 *
 * The returned view points into linear memory. It stays valid only until the
 * next call into the same instance, so the caller must decode or copy it
 * synchronously and never keep or transfer it.
 *
 * @param {WorkerAbi} abi
 * @param {number} opcode
 * @param {Uint8Array[]} parts
 * @returns {Uint8Array}
 */
export function invokeScalarRpc(abi, opcode, parts) {
  let total = 1;
  for (const part of parts) {
    total += part.byteLength;
  }
  const ptr = Number(abi.prepare(total)) >>> 0;
  if (ptr === 0) {
    throw new Error(`Worker request of ${total} B exceeds the worker limit`);
  }
  const input = linearView(abi.memory, ptr, total);
  input[0] = opcode;
  let at = 1;
  for (const part of parts) {
    input.set(part, at);
    at += part.byteLength;
  }
  const outLen = Number(abi.invoke());
  const outPtr = Number(abi.outputPtr());
  return linearView(abi.memory, outPtr, outLen);
}
