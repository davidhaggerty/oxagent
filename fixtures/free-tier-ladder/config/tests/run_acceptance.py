"""Acceptance suite for the config normalizer rung.

Prints FREETIER_CONFIG_PASS only when every check passes; any failure
exits non-zero without printing the pass marker.
"""

import os
import sys

sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "src"))

from config_normalizer import normalize_config  # noqa: E402

failures = []


def check(name, condition, detail=""):
    if condition:
        print(f"ok: {name}")
    else:
        failures.append(f"{name}{': ' + detail if detail else ''}")
        print(f"FAIL: {name}{': ' + detail if detail else ''}")


def main() -> int:
    # 1. The keys are lowercased and stripped.
    check(
        "the keys are normalized",
        normalize_config({"  Timeout ": "5"}) == {"timeout": 5, "retries": 3},
        repr(normalize_config({"  Timeout ": "5"})),
    )
    # 2. The last value wins on a normalized-key collision.
    check(
        "the last value wins a collision",
        normalize_config({"timeout": 1, "TIMEOUT": 2})["timeout"] == 2,
        repr(normalize_config({"timeout": 1, "TIMEOUT": 2})),
    )
    # 3./4. The defaults.
    defaults = normalize_config({})
    check(
        "timeout defaults to 30 and retries to 3",
        defaults == {"timeout": 30, "retries": 3},
        repr(defaults),
    )
    # 5. The integers.
    check(
        "a digit string becomes an int",
        normalize_config({"timeout": "45"})["timeout"] == 45
        and isinstance(normalize_config({"timeout": "45"})["timeout"], int),
        repr(normalize_config({"timeout": "45"})),
    )
    check(
        "a non-integer timeout drops the key",
        "timeout" not in normalize_config({"timeout": "soon"}),
        repr(normalize_config({"timeout": "soon"})),
    )
    # 6. The tags.
    tags = normalize_config({"tags": " B , a ,, a "})
    check(
        "the tags are split, trimmed, lowercased, sorted and deduped",
        tags["tags"] == ["a", "b"],
        repr(tags),
    )
    check(
        "a list of tags is normalized too",
        normalize_config({"tags": ["X", " x ", ""]})["tags"] == ["x"],
        repr(normalize_config({"tags": ["X", " x ", ""]})),
    )
    check(
        "a non-string, non-list tags value drops the key",
        "tags" not in normalize_config({"tags": 7}),
        repr(normalize_config({"tags": 7})),
    )
    # 7. The path.
    check(
        "a relative path is made absolute against /srv",
        normalize_config({"path": "etc/app.conf"})["path"] == "/srv/etc/app.conf",
        repr(normalize_config({"path": "etc/app.conf"})),
    )
    check(
        "an absolute path is left alone",
        normalize_config({"path": "/etc/app.conf"})["path"] == "/etc/app.conf",
        repr(normalize_config({"path": "/etc/app.conf"})),
    )
    # 8. The boolean.
    check(
        "the strings true and false become booleans",
        normalize_config({"enabled": "TRUE"})["enabled"] is True
        and normalize_config({"enabled": "false"})["enabled"] is False,
        repr(normalize_config({"enabled": "TRUE"})),
    )
    check(
        "another enabled value drops the key",
        "enabled" not in normalize_config({"enabled": "yes"}),
        repr(normalize_config({"enabled": "yes"})),
    )
    # 9. The empty string.
    check(
        "an empty string drops the key",
        "name" not in normalize_config({"name": ""}),
        repr(normalize_config({"name": ""})),
    )
    # 10. The non-string key.
    check(
        "a non-string key drops the entry",
        7 not in normalize_config({7: "x"}),
        repr(normalize_config({7: "x"})),
    )
    # 11. The input is not mutated.
    raw = {"timeout": "9", "tags": " a "}
    normalize_config(raw)
    check(
        "the input is not mutated",
        raw == {"timeout": "9", "tags": " a "},
        repr(raw),
    )
    # 12. A non-mapping input.
    check(
        "a non-mapping input returns an empty mapping",
        normalize_config("nope") == {},
        repr(normalize_config("nope")),
    )

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("FREETIER_CONFIG_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
