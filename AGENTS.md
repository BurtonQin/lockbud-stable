# lockbud-stable agent rules

- Work incrementally.
- Keep patches small and testable.
- Skip `toys/reth` in all all-toys scripts/tests.
- Prefer deterministic output for JSON-facing data structures:
  - use BTreeMap/BTreeSet instead of HashMap/HashSet where ordering affects output.
- Do not rewrite unrelated architecture.
- For the resource identity plan, follow `.codex/prompts/PLAN_resource_identity.md`.
- After each phase, update `CODEX_PROGRESS_resource_identity.md`.
- If blocked, write `CODEX_BLOCKED_resource_identity.md`.

## Standard verification

Run as applicable:

```bash
cargo test
bash scripts/gen_all_toy_json.sh
python3 scripts/check_all_toy_json.py target/lockbud-json/toys
