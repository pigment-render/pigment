//! Per-stage wall time, behind the `profile` cargo feature (Task 11's performance loop).
//!
//! Code marks a stage with `let _s = profile::span(Stage::Noise);`. Time is exclusive: a span
//! opened inside another pauses the outer one, so the stages add up to the time spent inside
//! the outermost spans (`render` and `encode_png` open one each). Time outside any span is not
//! counted. Without the feature `span` returns an empty value with no `Drop`, so it compiles to
//! nothing.
//!
//! The clock is `std::time::Instant` natively. `wasm32-unknown-unknown` has no clock of its own:
//! the binding passes one in with `set_clock` (`performance.now()`), until then every time is 0.

/// A stage of the frame. `NAMES` gives each one's label, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Stage {
    /// Inside `render` but in no finer stage: op dispatch, pool, tiny bits.
    Other,
    /// Command buffer decode and validation.
    Decode,
    /// The output pixmap's allocation.
    Setup,
    /// Top-level fills and strokes whose box is large (background, sky, core).
    Fill,
    /// Top-level fills and strokes whose box is small (stars, dust, glows).
    Stars,
    /// Fast's coarse groups: children drawn onto the grid, colour matrix.
    Group,
    /// Noise layers: the shape mask on its grids.
    Mask,
    /// Noise layers: turbulence on the grid, colour matrix, threshold.
    Noise,
    /// Every blur (grid blurs, edge normalising, Exact blurs).
    Blur,
    /// Upsample and merge of grid layers, layer composites.
    Composite,
    /// The grain tile and its fill.
    Grain,
    /// Fast's coarse frame: the final pass's upsampling of the cell grid.
    Upsample,
    /// PNG encoding: row packing, headers, the output buffer.
    Encode,
    /// PNG encoding: the zlib stream's Adler-32 ("speed").
    Adler,
    /// PNG encoding: the IDAT chunk's CRC-32 ("speed").
    Crc,
}

/// Number of stages.
pub const COUNT: usize = 15;

/// Each stage's label, indexed by `Stage as usize`.
pub const NAMES: [&str; COUNT] = [
    "other",
    "decode",
    "setup",
    "fill",
    "stars",
    "group",
    "mask",
    "noise",
    "blur",
    "composite",
    "grain",
    "upsample",
    "encode",
    "adler32",
    "crc32",
];

/// Paths whose device box is under this many pixels count as `Stars`.
pub(crate) const SMALL_PATH_PX: f32 = 128.0 * 128.0;

#[cfg(feature = "profile")]
mod on {
    use super::{COUNT, Stage};
    use std::cell::RefCell;

    struct State {
        acc: [f64; COUNT],
        stack: Vec<Stage>,
        last: f64,
        clock: fn() -> f64,
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn default_clock() -> f64 {
        use std::sync::OnceLock;
        use std::time::Instant;
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
    }

    #[cfg(target_arch = "wasm32")]
    fn default_clock() -> f64 {
        0.0
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State {
            acc: [0.0; COUNT],
            stack: Vec::with_capacity(16),
            last: 0.0,
            clock: default_clock,
        });
    }

    /// Open `stage`, pausing the stage it is nested in.
    pub(crate) fn enter(stage: Stage) {
        STATE.with_borrow_mut(|s| {
            let now = (s.clock)();
            if let Some(&cur) = s.stack.last() {
                s.acc[cur as usize] += now - s.last;
            }
            s.stack.push(stage);
            s.last = now;
        });
    }

    /// Close the innermost stage, resuming the one around it.
    pub(crate) fn exit() {
        STATE.with_borrow_mut(|s| {
            let now = (s.clock)();
            if let Some(cur) = s.stack.pop() {
                s.acc[cur as usize] += now - s.last;
            }
            s.last = now;
        });
    }

    /// Make the innermost open stage `stage`: the time since it opened or last resumed counts
    /// there.
    pub(crate) fn retag(stage: Stage) {
        STATE.with_borrow_mut(|s| {
            if let Some(top) = s.stack.last_mut() {
                *top = stage;
            }
        });
    }

    /// The innermost open stage, if any.
    pub(crate) fn current() -> Option<Stage> {
        STATE.with_borrow(|s| s.stack.last().copied())
    }

    /// Milliseconds per stage since the last `take`, then zero them.
    pub fn take() -> [f64; COUNT] {
        STATE.with_borrow_mut(|s| std::mem::replace(&mut s.acc, [0.0; COUNT]))
    }

    /// Use `f` (milliseconds) as the clock.
    pub fn set_clock(f: fn() -> f64) {
        STATE.with_borrow_mut(|s| s.clock = f);
    }
}

#[cfg(feature = "profile")]
pub use on::{set_clock, take};

/// An open stage; closing happens on drop.
#[cfg(feature = "profile")]
#[must_use]
pub(crate) struct Span(());

#[cfg(feature = "profile")]
impl Drop for Span {
    fn drop(&mut self) {
        on::exit();
    }
}

/// An open stage; with the feature off it is nothing.
#[cfg(not(feature = "profile"))]
#[must_use]
pub(crate) struct Span;

/// Open `stage` until the returned value drops.
#[inline(always)]
pub(crate) fn span(stage: Stage) -> Span {
    #[cfg(feature = "profile")]
    {
        on::enter(stage);
        Span(())
    }
    #[cfg(not(feature = "profile"))]
    {
        let _ = stage;
        Span
    }
}

/// Open a stage only when nothing finer than `Other` is open, choosing it with `pick` (which
/// does not run when the feature is off). Draws nested inside a group or a noise layer count
/// toward that stage instead.
#[inline(always)]
pub(crate) fn span_top(pick: impl FnOnce() -> Stage) -> Option<Span> {
    #[cfg(feature = "profile")]
    {
        matches!(on::current(), Some(Stage::Other)).then(|| span(pick()))
    }
    #[cfg(not(feature = "profile"))]
    {
        let _ = pick;
        None
    }
}

/// Move `span` (from [`span_top`], innermost and with no span opened inside it yet) to the
/// stage `pick` chooses, when it is open: its whole time so far counts there. A draw opens its
/// span before building its path, so the path counts too, then picks `Stars` or `Fill` from the
/// path's box. `pick` does not run when the span is not open or the feature is off.
#[inline(always)]
pub(crate) fn retag(span: &Option<Span>, pick: impl FnOnce() -> Stage) {
    #[cfg(feature = "profile")]
    if span.is_some() {
        on::retag(pick());
    }
    #[cfg(not(feature = "profile"))]
    {
        let _ = (span, pick);
    }
}

#[cfg(all(test, feature = "profile"))]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static NOW: Cell<f64> = const { Cell::new(0.0) };
    }
    fn fake() -> f64 {
        NOW.get()
    }
    fn tick(ms: f64) {
        NOW.set(NOW.get() + ms);
    }

    #[test]
    fn nested_spans_count_exclusive_time() {
        set_clock(fake);
        take();
        {
            let _o = span(Stage::Other);
            tick(1.0);
            {
                let _n = span(Stage::Noise);
                tick(2.0);
                {
                    let _b = span(Stage::Blur);
                    tick(4.0);
                }
                tick(8.0);
            }
            tick(16.0);
        }
        tick(100.0); // outside every span: not counted
        let t = take();
        assert_eq!(t[Stage::Other as usize], 17.0);
        assert_eq!(t[Stage::Noise as usize], 10.0);
        assert_eq!(t[Stage::Blur as usize], 4.0);
        assert_eq!(t.iter().sum::<f64>(), 31.0);
        assert_eq!(take(), [0.0; COUNT], "take zeroes");
    }

    #[test]
    fn span_top_opens_only_directly_under_other() {
        set_clock(fake);
        take();
        {
            let _o = span(Stage::Other);
            {
                let _f = span_top(|| Stage::Stars);
                tick(3.0);
            }
            {
                let _g = span(Stage::Group);
                let _f = span_top(|| Stage::Fill);
                tick(5.0);
            }
        }
        let t = take();
        assert_eq!(t[Stage::Stars as usize], 3.0);
        assert_eq!(t[Stage::Group as usize], 5.0);
        assert_eq!(t[Stage::Fill as usize], 0.0);
    }

    #[test]
    fn retag_moves_the_open_span() {
        set_clock(fake);
        take();
        {
            let _o = span(Stage::Other);
            {
                let f = span_top(|| Stage::Fill);
                tick(3.0); // building the path: counts where the draw ends up
                retag(&f, || Stage::Stars);
                tick(2.0);
            }
            {
                let _g = span(Stage::Group);
                let f = span_top(|| Stage::Fill);
                retag(&f, || panic!("no span is open here"));
                tick(5.0);
            }
        }
        let t = take();
        assert_eq!(t[Stage::Stars as usize], 5.0);
        assert_eq!(t[Stage::Fill as usize], 0.0);
        assert_eq!(t[Stage::Group as usize], 5.0);
    }

    #[test]
    fn names_match_stages() {
        assert_eq!(NAMES[Stage::Encode as usize], "encode");
        assert_eq!(NAMES[Stage::Other as usize], "other");
        assert_eq!(NAMES[Stage::Crc as usize], "crc32");
        assert_eq!(NAMES.len(), Stage::Crc as usize + 1);
    }
}
