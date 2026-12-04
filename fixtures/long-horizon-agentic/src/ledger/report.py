"""Human-readable reconciliation reports."""

from typing import Any


def render_report(result: dict[str, Any]) -> str:
    """Render a deterministic report for a reconciliation result."""

    missing = ", ".join(result.get("missing", [])) or "NONE"
    extra = ", ".join(result.get("extra", [])) or "NONE"
    mismatched = result.get("mismatched", [])
    status = "PASS" if not result.get("missing") and not result.get("extra") else "FAIL"
    return "\n".join(
        [
            "RECONCILIATION",
            f"MISSING: {missing}",
            f"EXTRA: {extra}",
            f"MISMATCHED: {len(mismatched)}",
            f"STATUS: {status}",
        ]
    )

