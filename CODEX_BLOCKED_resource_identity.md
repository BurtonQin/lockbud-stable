# Resource Identity Blockers

Updated: 2026-05-18

## Live Session TCP Smoke

- Blocker: the current sandbox denies localhost TCP bind from the rustc callback process.
- Command attempted:
  - `RUSTC=$(realpath ../../target/debug/lockbud-stable) LOCKBUD_MODE=server LOCKBUD_SERVER_ADDR=127.0.0.1:7879 TARGET_CRATE_NAME=manual-impl-sync cargo check`
- Observed failure:
  - `[lockbud] failed to bind 127.0.0.1:7879: Operation not permitted (os error 1)`
- Impact:
  - The server code compiles, but `lockbud_client` live calls against `ping`, `session.info`, `sync_adts`, `diagnostics.run`, `cache.summary`, `mcp.tools`, and `exit` could not be exercised in this environment.
- Next verification needed outside this sandbox:
  - Start a toy crate with `LOCKBUD_MODE=server`.
  - Run `lockbud_client` against the configured address for the required protocol smoke test.
