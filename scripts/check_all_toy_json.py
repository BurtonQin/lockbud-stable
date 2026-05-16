#!/usr/bin/env python3
"""Validate generated Lockbud toy JSON summaries."""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any


def fail(path: Path, message: str) -> str:
    return f"{path}: {message}"


def canonical(data: Any) -> str:
    return json.dumps(data, indent=2, sort_keys=True) + "\n"


def check_file(path: Path) -> list[str]:
    errors: list[str] = []
    try:
        text = path.read_text(encoding="utf-8")
        data = json.loads(text)
    except Exception as exc:  # noqa: BLE001 - report all parse/read failures.
        return [fail(path, f"not parseable JSON: {exc}")]

    if data.get("schema_version") != 1:
        errors.append(fail(path, "schema_version must be 1"))

    resources = data.get("resources")
    if not isinstance(resources, list):
        errors.append(fail(path, "resources must be a list"))
        resources = []

    resource_ids: set[int] = set()
    for idx, resource in enumerate(resources):
        if not isinstance(resource, dict):
            errors.append(fail(path, f"resources[{idx}] must be an object"))
            continue
        resource_id = resource.get("id")
        if not isinstance(resource_id, int):
            errors.append(fail(path, f"resources[{idx}].id must be an integer"))
            continue
        if resource_id in resource_ids:
            errors.append(fail(path, f"duplicate resource id {resource_id}"))
        resource_ids.add(resource_id)

    ops = data.get("ops")
    if not isinstance(ops, list):
        errors.append(fail(path, "ops must be a list"))
        ops = []

    op_ids: set[str] = set()
    for idx, op in enumerate(ops):
        if not isinstance(op, dict):
            errors.append(fail(path, f"ops[{idx}] must be an object"))
            continue
        op_id = op.get("id")
        if not isinstance(op_id, str) or not op_id:
            errors.append(fail(path, f"ops[{idx}].id must be a non-empty string"))
        elif op_id in op_ids:
            errors.append(fail(path, f"duplicate op id {op_id}"))
        else:
            op_ids.add(op_id)

        refs = op.get("resource_ids", [])
        if not isinstance(refs, list):
            errors.append(fail(path, f"ops[{idx}].resource_ids must be a list"))
            continue
        for resource_id in refs:
            if resource_id not in resource_ids:
                errors.append(
                    fail(path, f"op {op_id} references missing resource {resource_id}")
                )

    relations = data.get("relations")
    if not isinstance(relations, list):
        errors.append(fail(path, "relations must be a list"))
        relations = []

    seen_relations: set[str] = set()
    for idx, relation in enumerate(relations):
        if not isinstance(relation, dict):
            errors.append(fail(path, f"relations[{idx}] must be an object"))
            continue
        encoded = json.dumps(relation, sort_keys=True)
        if encoded in seen_relations:
            errors.append(fail(path, f"duplicate relation object at index {idx}"))
        seen_relations.add(encoded)

        for key in ("from", "to"):
            endpoint = relation.get(key)
            if endpoint not in op_ids and endpoint not in resource_ids:
                errors.append(
                    fail(path, f"relation {idx} {key} endpoint does not exist: {endpoint!r}")
                )

    expected = canonical(data)
    if text != expected:
        errors.append(fail(path, "JSON is not deterministic canonical output"))

    return errors


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: check_all_toy_json.py target/lockbud-json/toys", file=sys.stderr)
        return 2

    root = Path(sys.argv[1])
    if not root.exists():
        print(f"{root}: does not exist", file=sys.stderr)
        return 2

    files = sorted(root.glob("*/crate_sync_info.json"))
    if not files:
        print(f"{root}: no crate_sync_info.json files found", file=sys.stderr)
        return 1

    errors: list[str] = []
    for path in files:
        errors.extend(check_file(path))

    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1

    print(f"validated {len(files)} toy JSON files")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
