// node --test bench/cloudflare/stats.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";
import { diffRows, percentile, summarize, trimmedMean } from "./stats.mjs";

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
