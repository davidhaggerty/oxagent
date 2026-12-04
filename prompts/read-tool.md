Read one text file from anywhere on disk; use `glob` to locate files first.

`path` may be workspace-relative or absolute. The operator's credential state
(the OxAgent config dir and home state dirs) is masked and rejected, as are
files over 1 MB. One call returns at most 400 lines plus the file's total line
count — when the result is truncated, continue with `start_line` and
`end_line` (1-based, inclusive) instead of re-reading the whole file. Tool
results trimmed by the session's output cap name a spool file they saved the
full output to; `read` resolves that path.
