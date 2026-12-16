
// Browsers and edge runtimes: `await init(source)` instantiates once and returns the bound
// functions; later calls return the same ones. `source` is a WebAssembly.Module, the .wasm's bytes,
// or (by default) pigment_wasm_bg.wasm next to this file, fetched.
let bound;
export default async function init(source) {
  if (bound) return bound;
  if (source === undefined) source = await fetch(new URL("pigment_wasm_bg.wasm", import.meta.url));
  // The compiled module is kept (bind's `renew` makes a new instance from it after a broken call).
  let instance, module;
  if (source instanceof WebAssembly.Module) {
    module = source;
    instance = await WebAssembly.instantiate(source, imports);
  } else if (typeof Response === "function" && source instanceof Response) {
    // instantiateStreaming needs the application/wasm MIME type; fall back to the bytes otherwise.
    const bytes = source.headers.get("Content-Type") === "application/wasm" ? null : await source.arrayBuffer();
    ({ module, instance } = await (bytes ? WebAssembly.instantiate(bytes, imports) : WebAssembly.instantiateStreaming(source, imports)));
  } else {
    ({ module, instance } = await WebAssembly.instantiate(source, imports));
  }
  return (bound ??= bind(instance.exports, module));
}

// `initSync(source)`: as `init`, synchronously, from a WebAssembly.Module or the .wasm's bytes
// (compiled here: browsers refuse a synchronous compile on the main thread past a few KB, so pass
// a Module there). The same bound functions as `init`: whichever runs first instantiates.
// For code that cannot await, such as a Worker's global scope (`prepare` in packages/render).
export function initSync(source) {
  if (bound) return bound;
  const module = source instanceof WebAssembly.Module ? source : new WebAssembly.Module(source);
  return (bound = bind(new WebAssembly.Instance(module, imports).exports, module));
}
