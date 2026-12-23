# freezeshot

- Add dependencies with `cargo add`, never by typing versions.
- Conventional commits (`feat:`, `fix:`, `perf:`, `test:`, `docs:`, `refactor:`, `chore:`), one logical change each.
- Before committing: `mise run check` (fmt, clippy, unit tests, dependency audit) and `mise run e2e`
  (tests/e2e in a podman or docker container, 15 seconds). With `NO_GPU=1` it runs as in CI, through shared memory.
- A test for a bug has to fail without the fix: run it against the code before.
- The time from the key to the frozen screen is what this is for: measure it before and after a change of
  `src/overlay.rs`, `src/memory.rs` or `src/service.rs`.
- No sleeps: wait for the compositor.
