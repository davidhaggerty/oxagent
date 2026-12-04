`workspace_patch` is mutation-only. Its `operations` array accepts only `op: "create"`, `op: "update"`, or `op: "delete"`.

For inspection, call `read`, `grep`, or `glob` instead. Do not send an `operation` field to `workspace_patch`.
