#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_ROOT="$ROOT/target/lockbud-json/toys"
RUSTC_WRAPPER="$ROOT/target/debug/lockbud-stable"

mkdir -p "$OUT_ROOT"

if [[ ! -x "$RUSTC_WRAPPER" ]]; then
  cargo build --manifest-path "$ROOT/Cargo.toml"
fi

status=0

for manifest in "$ROOT"/toys/*/Cargo.toml; do
  toy_dir="${manifest%/Cargo.toml}"
  toy_name="$(basename "$toy_dir")"

  case "$toy_name" in
    reth)
      echo "SKIP $toy_name"
      continue
      ;;
  esac

  crate_name="$(awk -F'"' '/^name = / { print $2; exit }' "$manifest")"
  if [[ -z "$crate_name" ]]; then
    echo "FAIL $toy_name: missing package name" >&2
    status=1
    continue
  fi

  target_crate="${crate_name//-/_}"
  out_dir="$OUT_ROOT/$toy_name"
  log_file="$out_dir/cargo_check.log"
  json_file="$out_dir/crate_sync_info.json"

  mkdir -p "$out_dir"

  echo "CHECK $toy_name"
  cargo clean --manifest-path "$manifest" >"$out_dir/cargo_clean.log" 2>&1 || true

  if LOCKBUD_ANALYSIS_SCOPE=local-only \
    LOCKBUD_TARGET_CRATE="$target_crate" \
    RUSTC="$RUSTC_WRAPPER" \
    cargo check --manifest-path "$manifest" >"$log_file" 2>&1; then
    check_status=0
  else
    check_status=$?
    status=1
  fi

  python3 - "$toy_name" "$crate_name" "$target_crate" "$manifest" "$log_file" "$json_file" "$check_status" <<'PY'
import json
import re
import sys
from pathlib import Path

toy_name, crate_name, target_crate, manifest, log_file, json_file, check_status = sys.argv[1:]
log_path = Path(log_file)
text = log_path.read_text(encoding="utf-8", errors="replace") if log_path.exists() else ""

summary = None
functions = []
current_function = None
resources = {}
ops = []
findings = []

summary_re = re.compile(
    r"lockbud-resource: crate=(?P<crate>\S+) functions=(?P<functions>\d+) "
    r"operations=(?P<operations>\d+) escapes=(?P<escapes>\d+) warnings=(?P<warnings>\d+)"
)
function_re = re.compile(r"lockbud-resource: function=(?P<function>.+)")
op_re = re.compile(
    r"\s*op=(?P<kind>\w+) span=(?P<span>.*?) resources=\[(?P<resources>.*)\]\s*$"
)
resource_re = re.compile(r"#(?P<id>\d+):(?P<type>.*?):(?P<origin>.*?)(?=, #\d+:|$)")

for line in text.splitlines():
    if match := summary_re.search(line):
        summary = {
            "crate": match.group("crate"),
            "functions": int(match.group("functions")),
            "operations": int(match.group("operations")),
            "escapes": int(match.group("escapes")),
            "warnings": int(match.group("warnings")),
        }
        continue

    if match := function_re.search(line):
        current_function = match.group("function")
        functions.append(current_function)
        continue

    if "finding=" in line:
        raw = line.split("finding=", 1)[1].strip()
        try:
            findings.append(json.loads(raw))
        except json.JSONDecodeError as exc:
            findings.append({
                "ParseError": {
                    "raw": raw,
                    "error": str(exc),
                }
            })
        continue

    if match := op_re.match(line):
        resource_ids = []
        for resource_match in resource_re.finditer(match.group("resources")):
            resource_id = int(resource_match.group("id"))
            resource_ids.append(resource_id)
            resources[resource_id] = {
                "id": resource_id,
                "type": resource_match.group("type"),
                "origin": resource_match.group("origin"),
            }

        ops.append({
            "id": f"op{len(ops):06d}",
            "function": current_function,
            "kind": match.group("kind"),
            "span": match.group("span"),
            "resource_ids": sorted(set(resource_ids)),
        })

data = {
    "schema_version": 1,
    "toy": toy_name,
    "crate": crate_name,
    "target_crate": target_crate,
    "manifest_path": str(Path(manifest).as_posix()),
    "cargo_check": {
        "status": "ok" if check_status == "0" else "failed",
        "exit_code": int(check_status),
        "log": str(log_path.as_posix()),
    },
    "summary": summary or {
        "crate": target_crate,
        "functions": 0,
        "operations": 0,
        "escapes": 0,
        "warnings": 0,
    },
    "functions": sorted(set(functions)),
    "resources": [resources[key] for key in sorted(resources)],
    "ops": sorted(ops, key=lambda op: op["id"]),
    "relations": [],
    "findings": findings,
}

Path(json_file).write_text(
    json.dumps(data, indent=2, sort_keys=True) + "\n",
    encoding="utf-8",
)
PY
done

exit "$status"
