//! Emitted-code subset lint (tools/lint-generated.py): no heap, no
//! host FP, no bare arithmetic, allowlisted panic! only, no
//! unsafe/ambient state in the generated ISA code and its seam.
//!
//! The standalone script is the primary gate (CI can run it without
//! cargo); this wrapper exists so a plain `cargo test` also catches
//! a backend/runtime change that breaks the subset. It costs ~1.5s
//! (measured on the P4-lite tree) and needs only python3 stdlib;
//! if python3 is absent the test skips loudly rather than failing
//! an otherwise-valid Rust-only environment -- CI must run the
//! script directly so the skip cannot mask a regression there.

use std::process::Command;

#[test]
fn generated_subset_lint() {
    let root = env!("CARGO_MANIFEST_DIR");
    let script = format!("{root}/tools/lint-generated.py");
    let out = match Command::new("python3").arg(&script).output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping lint-generated: python3 not found");
            return;
        }
        Err(e) => panic!("failed to spawn python3 {script}: {e}"),
    };
    assert!(
        out.status.success(),
        "lint-generated failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn generated_subset_lint_self_test() {
    let root = env!("CARGO_MANIFEST_DIR");
    let script = format!("{root}/tools/lint-generated.py");
    let out = match Command::new("python3")
        .arg(&script)
        .arg("--self-test")
        .output()
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping lint-generated --self-test: no python3");
            return;
        }
        Err(e) => panic!("failed to spawn python3 {script}: {e}"),
    };
    assert!(
        out.status.success(),
        "lint-generated --self-test failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}
