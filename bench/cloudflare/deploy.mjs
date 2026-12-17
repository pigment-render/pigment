// Deploys the bench Worker `pigment-cpu-test` from this repo's current code (see README.md).
//
//   node bench/cloudflare/deploy.mjs [--no-build]
//
// 1. Builds the WASM (scripts/build-wasm.sh; cargo is incremental, so an unchanged tree is quick).
//    `--no-build` skips that, but still refuses a build older than the Rust and glue sources.
// 2. Bundles worker.ts with wrangler (packages/render's TypeScript source, the web .wasm and the
//    nebula build's web .wasm, and
//    Seedwall's nebula draw from SEEDWALL_DIR via two aliases) and deploys it to workers.dev.
// 3. Saves the workers.dev URL wrangler prints to bench/cloudflare/.local.json (git-ignored), for
//    run.mjs. The URL holds the account's subdomain: never commit it.
// Env: SEEDWALL_DIR (the Seedwall checkout with src/generators/nebula.ts; default: the
// seedwall-pigment-nebula worktree next to this repo's main checkout).
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = resolve(HERE, "../..");
export const LOCAL = join(HERE, ".local.json");
const WASM = join(REPO, "packages/render/wasm/web/pigment_wasm_bg.wasm");
// The nebula build, which the Worker also bundles (round 24: `/strips?child=rust`).
const NEBULA_WASM = join(REPO, "packages/render/wasm/nebula/web/pigment_wasm_bg.wasm");
const WRANGLER = join(REPO, "bench/node_modules/.bin/wrangler");

/** Newest mtime of the files under `dir` (recursive) that `keep` accepts. */
function newest(dir, keep) {
  let m = 0;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) m = Math.max(m, newest(p, keep));
    else if (keep(e.name)) m = Math.max(m, statSync(p).mtimeMs);
  }
  return m;
}

/** Throws unless both web .wasm builds (default and nebula) are newer than every Rust source, Cargo manifest and JS glue file. */
export function checkWasmFresh() {
  for (const w of [WASM, NEBULA_WASM]) if (!existsSync(w)) throw new Error("the WASM build is missing: run bash scripts/build-wasm.sh");
  const src = Math.max(
    newest(join(REPO, "crates"), (f) => f.endsWith(".rs") || f.endsWith(".js") || f === "Cargo.toml"),
    statSync(join(REPO, "Cargo.toml")).mtimeMs,
    statSync(join(REPO, "Cargo.lock")).mtimeMs,
  );
  if (Math.min(statSync(WASM).mtimeMs, statSync(NEBULA_WASM).mtimeMs) < src) throw new Error("the WASM build is older than the Rust sources: run bash scripts/build-wasm.sh (or deploy without --no-build)");
}

/** The Seedwall checkout whose nebula draw() the Worker bundles. */
export function seedwallDir() {
  const candidates = [];
  if (process.env.SEEDWALL_DIR) candidates.push(resolve(process.env.SEEDWALL_DIR));
  candidates.push(resolve(REPO, "../seedwall-pigment-nebula"));
  // From a git worktree, also look next to the main checkout.
  try {
    const common = execFileSync("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { cwd: REPO, encoding: "utf8" }).trim();
    candidates.push(resolve(dirname(common), "../seedwall-pigment-nebula"));
  } catch { /* not a git checkout */ }
  const dir = candidates.find((d) => existsSync(join(d, "src/generators/nebula.ts")));
  if (!dir) throw new Error(`Seedwall's src/generators/nebula.ts not found (tried ${candidates.join(", ")}): set SEEDWALL_DIR`);
  return dir;
}

/** A deploy's id: the commit, "+" when the tree is dirty, and the time (base 36), unique per deploy. */
export function buildId() {
  let sha = "nogit";
  try {
    sha = execFileSync("git", ["rev-parse", "--short=8", "HEAD"], { cwd: REPO, encoding: "utf8" }).trim();
    if (execFileSync("git", ["status", "--porcelain", "--untracked-files=no"], { cwd: REPO, encoding: "utf8" }).trim()) sha += "+";
  } catch { /* not a git checkout */ }
  return `${sha}-${Date.now().toString(36)}`;
}

/**
 * Builds (unless noBuild), deploys and returns the workers.dev URL. The Worker gets `build` (default:
 * a new `buildId()`) as its `BUILD` constant: it logs it and sends it as `x-pigment-build`.
 */
export function deploy({ noBuild = false, build = buildId() } = {}) {
  if (!existsSync(WRANGLER)) throw new Error("wrangler is missing: run npm install in bench/");
  if (!noBuild) {
    const b = spawnSync("bash", [join(REPO, "scripts/build-wasm.sh")], { stdio: "inherit" });
    if (b.status !== 0) throw new Error("scripts/build-wasm.sh failed");
  }
  checkWasmFresh();
  const gens = join(seedwallDir(), "src/generators");
  console.error(`deploying pigment-cpu-test, build ${build} (Seedwall: ${gens})`);
  const r = spawnSync(WRANGLER, ["deploy", "--config", join(HERE, "wrangler.toml"),
    "--alias", `seedwall-nebula:${join(gens, "nebula.ts")}`, "--alias", `seedwall-rng:${join(gens, "shared/rng.ts")}`,
    "--define", `BUILD:${JSON.stringify(build)}`],
  { cwd: HERE, encoding: "utf8", env: { ...process.env, WRANGLER_HIDE_BANNER: "true", WRANGLER_SEND_METRICS: "false" } });
  // Echo wrangler's output with the subdomain, anything like an email and 32-hex ids (account
  // ids) masked.
  const out = `${r.stdout ?? ""}${r.stderr ?? ""}`;
  console.error(out.replace(/https:\/\/[^\s]+\.workers\.dev/g, "https://pigment-cpu-test.<subdomain>.workers.dev")
    .replace(/[^\s@]+@[^\s@]+\.[^\s@]+/g, "<email>").replace(/\b[0-9a-f]{32}\b/gi, "<id>"));
  if (r.status !== 0) throw new Error("wrangler deploy failed");
  const url = out.match(/https:\/\/pigment-cpu-test\.[a-z0-9-]+\.workers\.dev/)?.[0];
  if (!url) throw new Error("no workers.dev URL in wrangler's output: set PIGMENT_CF_URL");
  writeFileSync(LOCAL, `${JSON.stringify({ url }, null, 1)}\n`);
  return url;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    deploy({ noBuild: process.argv.includes("--no-build") });
    console.error(`deployed; URL saved to ${LOCAL}`);
  } catch (e) {
    console.error(String(e.message ?? e));
    process.exit(1);
  }
}
