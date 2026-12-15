
// Node: reads pigment_wasm_bg.wasm next to this file and instantiates it synchronously.
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const wasmModule = new WebAssembly.Module(readFileSync(join(__dirname, "pigment_wasm_bg.wasm")));
module.exports = bind(new WebAssembly.Instance(wasmModule, imports).exports, wasmModule);
