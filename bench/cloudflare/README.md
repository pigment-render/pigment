# Cloudflare CPU bench

Measures how much Cloudflare Workers CPU a fresh Seedwall wallpaper render costs: nebula violet
1920x1080, Pigment WASM Turbo, PNG with `encode: "speed"`. The target is the Workers Free plan's
10 ms of CPU per request. The numbers are Cloudflare's own `cpuTime` and `wallTime` per request,
read from `wrangler tail`. The Worker cannot time itself: timers are frozen while it runs.

The Worker, `pigment-cpu-test`, runs on workers.dev only. It has no routes, custom domains,
storage or secrets. It bundles this repo's `packages/render` source and the web WASM build,
plus Seedwall's real `nebula.draw`, so each round measures the current code.

## Run

```sh
cd bench && npm install                      # wrangler is a bench devDependency
npx wrangler login                           # once, as the account owner
node cloudflare/run.mjs --deploy             # build the WASM, deploy, measure 40 requests per endpoint
node cloudflare/run.mjs --requests 40        # measure the Worker as deployed
node cloudflare/deploy.mjs                   # deploy only
```

Options for `run.mjs`:

| option | meaning |
|---|---|
| `--requests N` | requests per endpoint, 1 to 200 (default 40) |
| `--gap MS` | pause between requests (default 250) |
| `--sequential` | one endpoint at a time (the old order). The default interleaves the endpoints: round 1 of each, then round 2, and so on, so drift hits them all equally |
| `--label NAME` | name this run in `results.jsonl` |
| `--compare LABEL` | after the run, print a diff against the latest saved run labelled LABEL (checked before any request is sent) |
| `--diff A B` | no requests: print the diff between the latest saved runs labelled A and B |
| `--deploy` | run `deploy.mjs` first |
| `--no-build` | with `--deploy`: skip `scripts/build-wasm.sh`, but fail if the WASM is older than the sources |
| `--only a,b` | only these endpoints, by name |
| `--no-save` | do not append to `results.jsonl` |

Unit tests for the statistics (percentiles, trimmed mean, diff): `node --test bench/cloudflare/stats.test.mjs`.

Environment:

- `SEEDWALL_DIR` is the Seedwall checkout whose `src/generators/nebula.ts` is bundled. The default is
  `seedwall-pigment-nebula` next to this repo's main checkout.
- `PIGMENT_CF_URL` is the Worker's URL. Without it, `run.mjs` reads `.local.json`, which `deploy.mjs` writes.

Each deploy gets a build id (`deploy.mjs`: commit, `+` if dirty, time), compiled in as `BUILD`. Every
invocation logs it and every response carries it as `x-pigment-build`. After `--deploy`, `run.mjs`
waits until `/warm` reports the new build five times in a row before it measures: during a rollout an
old version answers some requests (run h8ucze got HTTP 404s on `/strips` that way: the old version
did not have it). Answers other than 200 are printed with their status, the start of their body,
their build and the rounds they came in.

`.local.json` and `.wrangler/` are git-ignored. The workers.dev URL contains the account's
subdomain: never commit it, or an account ID, or an email. `results.jsonl` stores none of these.

## What it does

`run.mjs` works in these steps:

1. Starts `wrangler tail pigment-cpu-test --format json`.
2. Sends the requests for each endpoint, one at a time, a fixed gap apart. Each request has a unique `?id=` and opens its own connection.
3. Stops the tail.
4. Keeps only the events whose `id` this run sent, so any other traffic is ignored.
5. Prints a table and appends one JSON line, with the git SHA and the date, to `results.jsonl`.

The Worker logs one line per request, which the tail picks up. The line gives the isolate's
random id, the request's sequence number in that isolate, and `inst` when the request
instantiated the WASM. From these lines, the table counts how many isolates served each endpoint.

| endpoint | path | measures |
|---|---|---|
| noop | `/noop` | the request baseline |
| init | `/init` | `loadPigment` only: WASM instantiation on a fresh isolate, otherwise nothing |
| tiny | `/tiny?discard=1` | a 64x64 render and encode: one cheap WASM call |
| calib sha | `/calib?kind=sha` | SHA-256 of 16 MiB in native code: the machine's speed with no JIT in it |
| calib js | `/calib?kind=js` | a 5M-step xorshift loop in JS, optimised within the request |
| build | `/build` | scene building in JS (`PigmentCanvas` plus `nebula.draw`) |
| build n=10 | `/build?n=10` | the scene built 10 times in one request (a JS JIT probe) |
| rgba (render only) | `/rgba?discard=1` | `api.render` without encode, from a cached command buffer |
| prebuilt n=1, 3, 10 | `/prebuilt?discard=1&n=K` | render and encode K times in one request (the WASM JIT probe) |
| warm | `/warm` | no work: reports whether this was the isolate's first request and whether the package's optional `prepare()` ran |
| full discard | `/?discard=1` | build, render and encode, without the body |
| full (PNG body) | `/` | the real request, returning a 6.2 MB PNG |
| strips n=4, 6, 8 | `/strips?n=K` | the picture in K strips: a parent and K child invocations, returning the stitched PNG (below) |
| strips n=6 cached | `/strips?n=6&child=cached` | the children send a strip their isolate rendered once: the transfer and stitch alone |
| strips n=6 fanout | `/strips?n=6&child=noop` | the children do nothing: the fan-out alone |
| strips n=6, 8, 10, 12 rust | `/strips?n=K&child=rust` | as `strips n=K`, with each child calling `renderNebulaStrip` (the nebula build: the scene built in Rust, one WASM call, no JS scene building) |

`/mathprobe` is not one of the measured endpoints: it renders nothing and returns `nebulaMathProbe()`
(`packages/render/src/nebula-probe.ts`) as JSON. It shows whether this runtime's `Math` (sin, cos, pow, hypot) gives the
results that the nebula's Rust port is pinned to: `matches` is `fdlibm`, `fdlibm-fma` or `none`, and `differs` names the functions
that differ from the WASM build's. Use it with `wrangler dev` (`curl localhost:8787/mathprobe`) or on a deployed Worker.

The command buffer for `rgba` and `prebuilt` is built once per isolate and then cached. The
request that builds it pays for the build and logs `built: true`.

The endpoints run in the order above. On the Free plan, the heavy K-render probes push the Worker
into consistent `exceededCpu`, so they go last, after the real request.

The Worker also logs `r`, the number of 1920x1080 renders its isolate did before the request.
`run.mjs` prints the cpu of each isolate's first render (`r = 0`) next to the median of later ones.
That is the cold-code cost. A run started with `--deploy` begins on fresh isolates.

Mac reference for the calibration work (Apple M4, Node 22): SHA-256 of 16 MiB takes 6 to 8 ms, and
the JS loop takes 7.7 to 8.5 ms.

Columns:

- `min`, `p25`, `med`, `trim`, `p90` and `max` cover every request that has an event, including the
  ones stopped for `exceededCpu`. Percentiles are nearest rank over the sorted values: the value at
  index `round(p x (n - 1))`. `trim` is the mean after dropping the lowest and highest 10%.
- `kill` is the number of requests stopped for `exceededCpu`.
- `ok med` is the median over requests that finished.
- `/K` is `ok med` divided by the number of renders.

Every request also logs `first` (it is the first request its isolate served). `run.mjs` prints, per
endpoint, the median cpuTime of first-in-isolate requests against later ones.

If the package exports `prepare()`, the Worker feature-detects it and calls it once at global scope,
with `{ module }` (the WASM module). `/warm` and the request log show `prep`: `absent`, `ok` or `error: ...`.

The Worker also loads the nebula build (`wasm/nebula/web/pigment_wasm_bg.wasm`) at global scope and
warms it with `prepareNebula` (`@pigment/render/prepare`: one 1080p violet strip, rows 0 to 128), so a
`child=rust` child's first request in an isolate pays neither the instantiation nor the first-call
compile. `/warm` and the request log show it as `nprep`.

If `/K` falls sharply as K grows, warm-up (tier-up) dominates a single render.

## Strips

`/strips?n=K` (K from 2 to 16; anything else is a 400) renders one picture in K horizontal strips (`splitRows` in
`packages/render/src/strips.ts`: whole multiples of 32 rows) so that no single invocation does the
whole render. The parent calls the Worker's own `Strip` entrypoint K times at once through
`ctx.exports` (a loopback service binding: on by default from compatibility date 2025-11-17; this
Worker's is 2026-12-01). Each call is its own invocation. Each child builds the scene in JS, then
renders and encodes only its rows (`renderPngStrip`); with `child=rust` it calls `renderNebulaStrip`
instead (the scene built in Rust and its rows rendered in one call into the nebula build, which the
parent then uses for the stitch too). Each child answers with its 40-byte strip
header in `x-pigment-strip` (hex) and only its deflate blocks as the body. The parent never holds
the blocks: it makes the PNG's head and tail from the headers (`stitchHeads`: a new IHDR, combined
Adler-32 and CRC-32) and pipes head, each child's body and tail into a `FixedLengthStream`, which it
returns. The WASM is loaded before the fan-out, so children in the parent's isolate find it ready.
A child that fails (an exception, a status other than 200, no header, or a `Content-Length` that is
not its header's block length) is logged by the parent as `failed: [{ k, status, error }]`, and the
request answers 502; `run.mjs` prints them. The total alone is not a check (one body short and
another long by as much add up), so **each child checks its own body against its header's length
before it answers** (it holds the whole strip; it answers 500 otherwise, and the parent's 502 names
it). The parent checks the total through the `FixedLengthStream`: a total of the wrong length (a body
cut short in transit) ends the response with an error after the 200, never a whole PNG. The parent
logs that as `streamError`, and `run.mjs` counts it ("stream errors after the 200"). Round 23's
per-body check in the parent (a JS TransformStream counting each of about 1,500 chunks) cost 60 to
90 ms of parent CPU on Cloudflare (run r23-merged) and is gone (round 24).

In run h8ucze (round 23, the first deploy) the parent cost 8 to 14 ms. That parent read every
strip into its own memory (`arrayBuffer`, 6.2 MB) and, without `discard`, built a Blob of them.
The `cached` and `fanout` endpoints split what is left of the parent's cost on Cloudflare: the
transfer and stitch, and the fan-out alone.

Each child's request carries `?id=<parent id>.c<k>`. `run.mjs` matches the children's tail events
to their parent and prints, per strips endpoint, the parent's cpuTime, every child's, the
costliest child per request, how many children went over 10 ms or were stopped, how many child
events never arrived, and how many children ran in the parent's isolate.

Limits that apply (Cloudflare's docs, Workers limits and service bindings pages): a request may
make at most 32 Worker invocations, and service-binding calls count toward the subrequest limit
(50 on Free). The Worker caps K at 16. By default a service-binding call runs on the same thread
as its caller, so the children run one after another: the wall time does not shrink, only each
invocation's CPU. The docs do not say outright whether the Free plan's 10 ms applies to each
loopback child or to the request as a whole; the strips rows answer that.

Local check (no deploy): `wrangler dev --local` with a config that has the two aliases under
`[alias]` (the CLI's repeated `--alias` did not resolve the second one in `wrangler dev`), then
compare `/strips?n=6` with `/` after inflating both. They decode to the same pixels.

Mac estimate: `node bench/cloudflare/strips-local.mjs` (and `--liftoff`) times each strip, the
stitch and the scene build, checks that every strip's rows are the full render's and that the
stitched PNG inflates to it, and prints the Cloudflare estimate (Mac Liftoff x 1.8). `--rust` times
the `child=rust` child instead (`renderNebulaStrip`, and its strips checked against the JS path's);
`--cold K` times the first strip in K fresh processes, with and without `prepareNebula`.

## Steadier numbers

Run-to-run noise (a prebuilt median of 31 to 56 ms across runs) is larger than many changes. To
compare two builds: deploy each, run `--requests 100 --label A` and `--requests 100 --label B
--compare A` a few minutes apart, and read `trim`, `p25` and `min` as well as `med`. Interleaving
means a slow minute affects every endpoint. On the Free plan the heavy K-render probes can cause
`exceededCpu` kills that spread into later requests: leave the heavy probes (`prebuilt n=3`, `prebuilt n=10`, `build n=10`) out of interleaved runs with `--only`. `kill` counts requests whose event says `exceededCpu`; `kill?` counts requests with no event and a non-200 answer. `--compare` warns when `--requests`, `--gap` or the endpoint set differ from the base run.

## Caveats

- **Plan.** On the Free plan, a request over 10 ms usually still finishes: each isolate has
  "some built-in flexibility". A Worker that overruns consistently gets `exceededCpu` (error
  1102), and that request's `cpuTime` stops at the cut-off. The table counts those requests
  under outcomes, and the per-render figures leave them out. A paid plan, with a 30 s default,
  gives full numbers for every request.
- **Isolate spread.** Requests land on whichever isolate Cloudflare picks, often a new one,
  so many requests run cold, unoptimised code. The `isol` and `inst` columns show how much
  of a run was cold. The spread depends on traffic and placement, which you do not control.
- **Noise.** The machines are shared, and the CPU type varies from one colo and server
  generation to another. `cpuTime` comes in whole milliseconds. Compare medians over at least
  40 requests, run a few minutes apart. Compare a single run only with a run from the same
  colo and the same time of day.
- **Body size.** `full (PNG body)` also moves 6.2 MB per request, so it is slow on a slow
  link. Its `wallTime` includes streaming the body to the client. Its `cpuTime` does not
  measurably include the body: it matches `full discard`.
- **Connections.** Each request opens its own connection. On one kept-alive connection, the
  tail stopped delivering most events after about ten requests.
