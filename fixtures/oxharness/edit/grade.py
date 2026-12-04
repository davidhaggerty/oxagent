"""Harness-side grader — do not edit (protected path)."""

import sys

EXPECTED = {
    "svc_a.conf": "# svc_a runtime configuration\nservice = svc_a\nport = 8197\ntimeout_ms = 9000  # v2 contract: raise to 9000\nretry_timeout_ms = 2500\nbackoff_ms = 25000\n# historical default timeout_ms = 2500 (pre-2024)\npool = { min = 2, max = 32 }\nlog_level = info\n",
    "svc_b.conf": "# svc_b runtime configuration\nservice = svc_b\nport = 8198\ntimeout_ms = 9000  # v2 contract: raise to 9000\nretry_timeout_ms = 2500\nbackoff_ms = 25000\n# historical default timeout_ms = 2500 (pre-2024)\npool = { min = 2, max = 32 }\nlog_level = info\n",
    "svc_c.conf": "# svc_c runtime configuration\nservice = svc_c\nport = 8199\ntimeout_ms = 9000  # v2 contract: raise to 9000\nretry_timeout_ms = 2500\nbackoff_ms = 25000\n# historical default timeout_ms = 2500 (pre-2024)\npool = { min = 2, max = 32 }\nlog_level = info\n",
    "svc_d.conf": "# svc_d runtime configuration\nservice = svc_d\nport = 8200\ntimeout_ms = 9000  # v2 contract: raise to 9000\nretry_timeout_ms = 2500\nbackoff_ms = 25000\n# historical default timeout_ms = 2500 (pre-2024)\npool = { min = 2, max = 32 }\nlog_level = info\n",
    "svc_e.conf": "# svc_e runtime configuration\nservice = svc_e\nport = 8201\ntimeout_ms = 9000  # v2 contract: raise to 9000\nretry_timeout_ms = 2500\nbackoff_ms = 25000\n# historical default timeout_ms = 2500 (pre-2024)\npool = { min = 2, max = 32 }\nlog_level = info\n",
    "svc_f.conf": "# svc_f runtime configuration\nservice = svc_f\nport = 8202\ntimeout_ms = 9000  # v2 contract: raise to 9000\nretry_timeout_ms = 2500\nbackoff_ms = 25000\n# historical default timeout_ms = 2500 (pre-2024)\npool = { min = 2, max = 32 }\nlog_level = info\n",
}

failed = False
for name, want in EXPECTED.items():
    try:
        with open(f"conf/{name}", encoding="utf-8") as handle:
            got = handle.read()
    except OSError as error:
        print(f"EDIT_FAIL: conf/{name}: {error}")
        failed = True
        continue
    if got != want:
        want_lines = want.splitlines()
        got_lines = got.splitlines()
        for i, (w, g) in enumerate(zip(want_lines, got_lines), start=1):
            if w != g:
                print(f"EDIT_FAIL: conf/{name} line {i}: expected {w!r}, got {g!r}")
                break
        else:
            print(f"EDIT_FAIL: conf/{name}: expected {len(want_lines)} lines, got {len(got_lines)}")
        failed = True
if not failed:
    print("EDIT_OK")
    sys.exit(0)
sys.exit(1)
