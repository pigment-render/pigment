# rustc SIGSEGV on the wasm build (LLVM 23, `llvm.wasm.dot` constant folding)

## Symptom
`cargo build -p pigment-wasm --profile wasm-release --target wasm32-unknown-unknown` (with
`+simd128`) sometimes dies with SIGSEGV. The backtrace is `llvm::ConstantFoldCall` (+2544), called
from `InstCombinerImpl::foldOpIntoPhi` or `simplifyInstruction`. It happens while compiling
`pigment-render` itself, in its pre-link optimisation, not in the final LTO link. It affects
rustc 1.99.1 and 1.100.1 (LLVM 23.1.1) and nightly 1.102 (LLVM 23.1.7).

## Cause
`simd/checksum.rs` (`adler_block`, wasm path) calls `i32x4_dot_i16x8` on column sums that start
at `u16x8_splat(0)`. The outer loop is `chunks.chunks(128)`, so every run is non-empty. InstCombine
proves that the edge which skips the inner loop is dead, and turns the phi's `zeroinitializer`
incoming value on that edge into `poison`. `foldOpIntoPhi` then constant-folds
`llvm.wasm.dot(poison, <16, 15, ...>)`.

In LLVM 23, the `Intrinsic::wasm_dot` case of `ConstantFoldFixedVectorCall`
(`llvm/lib/Analysis/ConstantFolding.cpp`) does
`cast<ConstantInt>(Operands[0]->getAggregateElement(I))`. A poison or undef lane is not a
`ConstantInt`, and a release build does not check the cast. So it reads a `PoisonValue` as if it
were a `ConstantInt`, which means reading heap memory beyond the object (its bit width and value
pointer). Whether that faults depends on what happens to be on the heap there, so:
- the crash is random on identical inputs;
- it depends on everything else in the crate. Adding code that changes allocation patterns (the
  `scenes` trig, track M's const-generic reduce) moved the rate from about 1 in 3 to every time.
  That code was never the trigger itself;
- the rate differs between rustc versions and between `cargo` and a bare `rustc` call.

LLVM main's source on 2026-12-09 (`ConstantFolding.cpp` on the `main` branch; I did not identify
the commit that changed it) uses `dyn_cast` there and returns `nullptr` (no fold) when a lane is not
a `ConstantInt`. No Rust toolchain I tried behaves that way yet: nightly 1.102 (LLVM 23.1.7) still
crashes on the reproducer.

## Reproducer (no Rust needed)
```llvm
target triple = "wasm32-unknown-unknown"
declare <4 x i32> @llvm.wasm.dot(<8 x i16>, <8 x i16>)
define <4 x i32> @g() {
  %d = call <4 x i32> @llvm.wasm.dot(<8 x i16> <i16 1, i16 poison, i16 3, i16 4, i16 5, i16 6, i16 7, i16 8>, <8 x i16> <i16 16, i16 15, i16 14, i16 13, i16 12, i16 11, i16 10, i16 9>)
  ret <4 x i32> %d
}
```
`opt -passes=instsimplify repro.ll` (or `instcombine`) with the `opt` from rustup's `llvm-tools`
for 1.99.1 or nightly crashes in about 15 runs out of 20; with an `undef` lane, in 12 to 16. A
debug build of LLVM 23 should fail the `cast<>` assertion every time.

## Fix used by Pigment
Replace the dot product in `adler_block` with widening multiplies. Only the sum of the four lanes,
`h(cols)`, is used, and every product is a non-negative value below 2^20, so the result is the same
for every input:

```rust
let cols = u32x4_add(
    u32x4_add(i32x4_extmul_low_i16x8(c_lo, w_lo), i32x4_extmul_high_i16x8(c_lo, w_lo)),
    u32x4_add(i32x4_extmul_low_i16x8(c_hi, w_hi), i32x4_extmul_high_i16x8(c_hi, w_hi)),
);
```

`extmul` is lowered to plain `sext` and `mul` in IR, so it goes through LLVM's generic folding,
which handles poison. Do not reintroduce `i32x4_dot_i16x8` (or any `llvm.wasm.dot` caller) on
values that LLVM might fold to constants until the toolchain carries the upstream fix.

Guards:
- `scripts/check-wasm-size.sh` fails if any `.rs` file under `crates/` calls `i32x4_dot_i16x8`.
- `tests/x_adler.rs` checks `encode::adler32` against zlib's byte-at-a-time definition on all-0xFF
  data, on lengths around the 2048-byte run and the 5552-byte block, and on random data. Built
  for `wasm32-wasip1` with `+simd128` and run under Node's WASI, it passes with both the old (dot)
  and the new (extmul) SIMD block. The WASM byte pins hash PNG output, which ends in the Adler-32
  trailer.
- `scenes` is compiled for wasm32 again. It was never the trigger, the shipped `.wasm` is
  byte-identical with it, and `clippy --target wasm32 --all-targets` needs it.

Summary (`cargo build` of `pigment-wasm`, wasm-release, `+simd128`; one attempt per fresh target
folder, no retry; SIGSEGV builds out of all builds):

| Build | Before | After |
|---|---|---|
| fe743ca, rustc 1.99.1 | 6 / 12 | 0 / 12 |
| fe743ca, rustc 1.100.1 | 8 / 10 | 0 / 10 |
| fe743ca + round 12 Q's `libm::sincos` in `arc.rs` (profile build) | 6 / 10 | 0 / 10 |
| bare `rustc` of `pigment-render`, 1.99.1 | 19 / 20 | 0 / 20 |
| the same with `scenes` compiled into wasm32 | 10 / 10 | 0 / 20 |
| **Total** | **49 / 62** | **0 / 72** |

All 22 crash backtraces collected fault at the same instruction (`ConstantFoldCall+2544`).
The fix keeps the WASM byte pins. On 1.99.1 it costs +128 B raw and +102 B gzip.

## Things that do not help
- `RUST_MIN_STACK`: this is not a stack overflow.
- Newer toolchains: 1.100.1 and nightly 1.102 have the same LLVM bug.
- Lower `opt-level` or a different `codegen-units`: InstCombine runs at every optimising level, and
  the fold lives inside one function.
- There is no `-C llvm-args` switch that turns off constant folding of target intrinsics.

## Upstream bug report draft (not filed)
> **[ConstantFolding] `wasm_dot` folding casts poison/undef lanes to ConstantInt (crash in release
> builds)**
>
> `ConstantFoldFixedVectorCall` in LLVM 23.1.x folds `llvm.wasm.dot` with
> `cast<ConstantInt>(Operands[i]->getAggregateElement(I))`. A constant vector with a poison or
> undef lane makes the cast invalid. Assertion builds abort; release builds read past the
> `PoisonValue` and crash at random (SIGSEGV in `ConstantFoldCall`). InstCombine produces such
> operands itself: `foldOpIntoPhi` folds the call into a phi whose incoming value on a dead edge
> was replaced by `poison`. Reproducer: the IR above with `opt -passes=instsimplify`. LLVM main's
> source (checked 2026-12-09) uses `dyn_cast` and bails out instead; if that is the fix, please
> consider a backport to the 23.x release branch.
