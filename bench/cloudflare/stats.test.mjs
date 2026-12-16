// node --test bench/cloudflare/stats.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";
import { buildRow, buildStripRow, childId, httpErrors, compareWarnings, countSuspectKilled, diffRows, mergeLogs, percentile, summarize, trimmedMean, DIFF_FIELDS } from "./stats.mjs";

test("percentile: nearest rank over the sorted values", () => {
  const xs = [5, 1, 3, 2, 4];
  assert.equal(percentile(xs, 0), 1);
  assert.equal(percentile(xs, 0.25), 2);
  assert.equal(percentile(xs, 0.5), 3);
  assert.equal(percentile(xs, 0.9), 5);
  assert.equal(percentile(xs, 1), 5);
  assert.deepEqual(xs, [5, 1, 3, 2, 4], "input is not mutated");
});

test("percentile: empty input is undefined, one sample is itself", () => {
  assert.equal(percentile([], 0.5), undefined);
  assert.equal(percentile([7], 0), 7);
  assert.equal(percentile([7], 0.9), 7);
});

test("trimmedMean drops the tails and ignores outliers", () => {
  const xs = [1000, 10, 10, 10, 10, 10, 10, 10, 10, 0];
  assert.equal(trimmedMean(xs, 0.1), 10);
  assert.equal(trimmedMean([1, 2, 3, 4], 0), 2.5);
});

test("trimmedMean: empty, single and tiny inputs", () => {
  assert.equal(trimmedMean([], 0.1), undefined);
  assert.equal(trimmedMean([4], 0.1), 4);
  assert.equal(trimmedMean([1, 9], 0.45), 5, "never trims everything away");
  assert.equal(trimmedMean([1, 2, 9], 0.5), 2);
});

test("summarize: empty and single sample", () => {
  assert.deepEqual(summarize([]), { n: 0 });
  const s = summarize([3]);
  assert.deepEqual([s.n, s.min, s.p25, s.median, s.p90, s.max, s.trimmed], [1, 3, 3, 3, 3, 3, 3]);
});

test("summarize: several samples", () => {
  const s = summarize([4, 2, 8, 6, 10, 12, 14, 16, 18, 20]);
  assert.deepEqual([s.n, s.min, s.max, s.median], [10, 2, 20, 12]);
  assert.equal(s.trimmed, 11);
});

test("diffRows: matches endpoints by name, skips missing", () => {
  const a = { x: { median: 10, trimmed: 9, min: 5 }, only: { median: 1 } };
  const b = { x: { median: 12, trimmed: 9, min: 4 }, other: { median: 2 } };
  const d = diffRows(a, b);
  assert.deepEqual(d.map((r) => r.name), ["x"]);
  assert.equal(d[0].median.delta, 2);
  assert.equal(d[0].median.pct, 20);
  assert.equal(d[0].trimmed.delta, 0);
  assert.equal(d[0].min.delta, -1);
});

test("diffRows: undefined or zero base does not divide by zero", () => {
  const d = diffRows({ x: { median: 0 } }, { x: { median: 3 } });
  assert.equal(d[0].median.delta, 3);
  assert.equal(d[0].median.pct, undefined);
  assert.equal(diffRows({ x: {} }, { x: { median: 3 } })[0].median, undefined);
});

test("diffRows covers the first-in-isolate and later-request medians", () => {
  assert.ok(DIFF_FIELDS.includes("firstMedian") && DIFF_FIELDS.includes("laterReqMedian"));
  const d = diffRows({ x: { firstMedian: 40, laterReqMedian: 20 } }, { x: { firstMedian: 30, laterReqMedian: 22 } });
  assert.equal(d[0].firstMedian.delta, -10);
  assert.equal(d[0].laterReqMedian.pct, 10);
});

test("mergeLogs merges every JSON line of an event and skips junk", () => {
  const m = mergeLogs([{ message: ['{"iso":"a","seq":1,"first":true}'] }, { message: ["hello"] }, { message: ['{"inst":true,"r":0}'] }, {}]);
  assert.deepEqual(m, { iso: "a", seq: 1, first: true, inst: true, r: 0 });
  assert.equal(mergeLogs([]), null);
  assert.equal(mergeLogs(undefined), null);
  assert.deepEqual(mergeLogs([{ message: ['{"iso":"k","first":true}'] }]), { iso: "k", first: true }, "a killed request has only the entry line");
});

test("countSuspectKilled: non-200 with no event, not failed fetches", () => {
  const sent = [
    { hasEvent: false, status: 503 }, { hasEvent: false, status: 200 }, { hasEvent: true, status: 500 },
    { hasEvent: false, error: "x" }, { hasEvent: false, status: 1102 }, { hasEvent: false },
  ];
  assert.equal(countSuspectKilled(sent), 2);
  assert.equal(countSuspectKilled([]), 0);
});

test("compareWarnings flags different settings", () => {
  const base = { requests: 100, gapMs: 250, interleaved: true, endpoints: { a: {}, b: {} } };
  assert.deepEqual(compareWarnings(base, { ...base }), []);
  assert.equal(compareWarnings(base, { ...base, requests: 40, gapMs: 100 }).length, 2);
  assert.equal(compareWarnings(base, { ...base, endpoints: { a: {} } }).length, 1);
  assert.deepEqual(compareWarnings({}, base), [], "old lines lacking fields do not warn");
});

const ev = (cpu, outcome, lines) => ({ cpuTime: cpu, wallTime: cpu + 1, outcome, logs: lines.map((o) => ({ message: [JSON.stringify(o)] })) });
const ep = { name: "x", path: "/prebuilt?discard=1", k: 1 };

test("buildRow: first and later requests, killed requests with only the entry line", () => {
  const items = [
    { ev: ev(30, "ok", [{ iso: "a", seq: 1, first: true }, { inst: true, r: 0 }]), clientMs: 100, status: 200 },
    { ev: ev(10, "ok", [{ iso: "a", seq: 2, first: false }, { inst: false, r: 1 }]), clientMs: 90, status: 200 },
    { ev: ev(10, "exceededCpu", [{ iso: "b", seq: 1, first: true }]), clientMs: 80, status: 200 },
    { clientMs: 70, status: 503 },
    { clientMs: 60, status: 200 },
  ];
  const r = buildRow(ep, items);
  assert.equal(r.n, 3);
  assert.equal(r.killed, 1);
  assert.equal(r.suspectKilled, 1);
  assert.equal(r.isolates, 2);
  assert.equal(r.firstReqN, 2);
  assert.equal(r.laterReqN, 1);
  assert.equal(r.laterReqMedian, 10);
  assert.equal(r.okMedian, 30); // nearest rank of [10, 30] is the upper value
  assert.equal(r.outcomes["no event (HTTP 503)"], 1);
  assert.equal(r.outcomes["no event"], 1);
});

test("buildRow: no first requests and no later requests do not throw", () => {
  const onlyLater = buildRow(ep, [{ ev: ev(5, "ok", [{ iso: "a", seq: 3, first: false }]), status: 200 }]);
  assert.equal(onlyLater.firstReqN, 0);
  assert.equal(onlyLater.firstMedian, undefined);
  assert.equal(onlyLater.laterReqMedian, 5);
  const onlyFirst = buildRow(ep, [{ ev: ev(5, "ok", [{ iso: "a", seq: 1, first: true }]), status: 200 }]);
  assert.equal(onlyFirst.laterReqN, 0);
  assert.equal(onlyFirst.laterReqMedian, undefined);
  assert.equal(onlyFirst.firstMedian, 5);
});

test("buildRow: no events, no logs, no items", () => {
  const none = buildRow(ep, [{ status: 200 }, { error: "boom" }]);
  assert.equal(none.n, 0);
  assert.equal(none.median, undefined);
  assert.equal(none.firstMedian, undefined);
  assert.equal(none.laterReqMedian, undefined);
  assert.equal(none.outcomes["no event (fetch failed)"], 1);
  assert.equal(buildRow(ep, []).n, 0);
  const noLogs = buildRow({ name: "y", path: "/calib?kind=js", k: 0 }, [{ ev: { cpuTime: 4, wallTime: 4, outcome: "ok" }, status: 200 }]);
  assert.equal(noLogs.median, 4);
  assert.equal(noLogs.firstReqN, 0);
  assert.equal(noLogs.isolates, 0);
});

test("buildRow: per-render figures for K > 1", () => {
  const r = buildRow({ name: "k", path: "/prebuilt?discard=1&n=3", k: 3 }, [{ ev: ev(30, "ok", [{ iso: "a", first: true, r: 0 }]), status: 200 }]);
  assert.equal(r.perRenderMedian, 10);
});

test("childId: a strip child's id names its parent and index; other ids are not children", () => {
  assert.deepEqual(childId("abc-13-4.c2"), { parent: "abc-13-4", k: 2 });
  assert.equal(childId("abc-13-4"), undefined);
  assert.equal(childId("abc.cx"), undefined);
  assert.equal(childId(undefined), undefined);
});

test("buildStripRow: parent and child cpu, the costliest child per request, kills and isolates", () => {
  const child = (cpu, outcome, iso) => ev(cpu, outcome, [{ iso, role: "child" }]);
  const items = [
    { ev: ev(3, "ok", [{ iso: "p", role: "parent" }]), children: [child(7, "ok", "p"), child(9, "ok", "p"), child(8, "ok", "q")] },
    { ev: ev(2, "ok", [{ iso: "p", role: "parent" }]), children: [child(6, "ok", "p"), child(11, "exceededCpu", "p")] },
    { children: [] },
  ];
  const r = buildStripRow(items, 3);
  assert.equal(r.parent.n, 2);
  assert.equal(r.parent.median, 3);
  assert.equal(r.child.n, 5);
  assert.equal(r.child.max, 11);
  assert.deepEqual(r.maxChild, [9, 11]);
  assert.equal(r.childKilled, 1);
  assert.equal(r.missingChildren, 1 + 3); // one short in request 2, all three in request 3
  assert.equal(r.childSameIsolate, 4); // children whose isolate is their parent's
  assert.equal(r.childIsolates, 2);
  assert.equal(r.over10, 1); // children over the Free plan's 10 ms
});

test("buildStripRow: no events at all", () => {
  const r = buildStripRow([{ children: [] }], 6);
  assert.equal(r.parent.n, 0);
  assert.equal(r.child.n, 0);
  assert.deepEqual(r.maxChild, []);
  assert.equal(r.missingChildren, 6);
});

test("buildStripRow: failed children from the parents' logs", () => {
  const items = [
    { ev: ev(3, "ok", [{ iso: "p", role: "parent", failed: [{ k: 1, status: 500, error: "boom" }, { k: 4, status: 0, error: "Error: gone" }] }]), children: [] },
    { ev: ev(2, "ok", [{ iso: "p", role: "parent", failed: [{ k: 0, status: 500, error: "boom" }] }]), children: [] },
    { ev: ev(2, "ok", [{ iso: "p", role: "parent" }]), children: [] },
  ];
  const r = buildStripRow(items, 6);
  assert.equal(r.failedChildren, 3);
  assert.deepEqual(r.failReasons, { "500 boom": 2, "0 Error: gone": 1 });
});

test("httpErrors: answers other than 200 grouped by status, body and build, with their rounds", () => {
  const items = [
    { status: 200, round: 0 },
    { status: 404, round: 0, note: "not found", build: "old" },
    { status: 404, round: 1, note: "not found", build: "old" },
    { status: 502, round: 7, note: "children failed", build: "new" },
    { error: "TypeError: fetch failed", round: 9 },
  ];
  assert.deepEqual(httpErrors(items), [
    { key: '404 "not found" build old', count: 2, rounds: [0, 1] },
    { key: '502 "children failed" build new', count: 1, rounds: [7] },
    { key: "fetch failed: TypeError: fetch failed", count: 1, rounds: [9] },
  ]);
  assert.deepEqual(httpErrors([]), []);
});

test("buildStripRow: stream errors after the 200, from the parents' logs", () => {
  const items = [
    { ev: ev(3, "ok", [{ iso: "p", role: "parent" }, { role: "parent", streamError: "Error: strip 2: body length 99, header says 100" }]), children: [] },
    { ev: ev(2, "ok", [{ iso: "p", role: "parent" }]), children: [] },
  ];
  const r = buildStripRow(items, 6);
  assert.equal(r.streamErrors, 1);
  assert.deepEqual(r.streamErrorReasons, { "Error: strip 2: body length 99, header says 100": 1 });
});
