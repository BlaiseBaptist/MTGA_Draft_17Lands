# Linux check of the Rust workspace

- Commit: ea76d2b0cad5dedd6fd40eb2f722397e3d403e04
- Branch: claude/linux-workspace-test-lint-41z43n
- Toolchain: rustc 1.100.1, cargo 1.100.1 (Linux cloud container)
- No system libraries needed to be installed.

## cargo test --workspace --locked
Passed (exit 0): 825 passed, 0 failed, 3 ignored, across 19 test binaries plus doc-tests.
- mtga_app unit tests: 148 passed, 1 ignored
- mtga_core unit tests: 405 passed
- dataset_otj: 11 passed, 1 ignored
- real_data: 0 passed, 1 ignored
- The other integration test files: all passed

## cargo clippy --workspace --all-targets
Exit 0, no errors, 1 warning (clippy reports it for both the lib and lib test builds):

```
warning: the loop variable `p` is used to index `arrays.pips[card]`
   --> crates/mtga_core/src/advisor/simulator.rs:340:18
    |
340 |         for p in 0..k {
    |                  ^^^^
    |
note: for this index operation
   --> crates/mtga_core/src/advisor/simulator.rs:342:26
    |
342 |                 union |= arrays.pips[card][p];
    |                          ^^^^^^^^^^^^^^^^^^^^
    = note: `#[warn(clippy::needless_range_loop)]` on by default
```
