//! A curated set of resvg's own regression tests (`fixtures/`, 40 files from
//! https://github.com/linebender/resvg, `crates/resvg/tests/tests`, MIT OR Apache-2.0; see
//! `THIRD_PARTY.md`). Each must convert with no warnings and meet the fidelity bar against resvg
//! when drawn in Fast.

mod common;

use std::path::{Path, PathBuf};

fn svgs(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).expect("fixtures folder").flatten() {
        let p = e.path();
        if p.is_dir() {
            svgs(&p, out);
        } else if p.extension().is_some_and(|x| x == "svg") {
            out.push(p);
        }
    }
}

#[test]
fn resvg_fixtures_meet_the_bar() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut files = Vec::new();
    svgs(&dir, &mut files);
    files.sort();
    assert_eq!(files.len(), 40, "the curated set");
    let mut failures = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).expect("read");
        if let Err(e) = common::parity(&text) {
            failures.push(format!("{}: {e}", f.strip_prefix(&dir).unwrap().display()));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
