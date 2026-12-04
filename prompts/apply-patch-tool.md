Apply a patch to the workspace.

The `patch` value must be plain text in this exact outer form:

```text
*** Begin Patch
*** Add File: path/to/file
+file contents
*** Update File: path/to/file
@@
 context line
-old line
+new line
*** Delete File: path/to/file
*** End Patch
```

- Use workspace-relative paths only.
- Add-file content lines begin with `+`; update hunks use context, `-` removals, and `+` additions.
- Every Update hunk must include at least one `-` or `+` line. A hunk that only restates context changes nothing and is rejected ("has no additions or removals").
- Update-hunk context must match the file byte-for-byte — same text, same indentation — and identify exactly one location. "Update text was not found" means the context did not match: re-read the file and copy the lines exactly as they appear. A "found N matches" error means the context is ambiguous: expand the hunk with more surrounding lines until it is unique.
- If one hunk keeps failing, switch to `edit` (exact old/new replacement) or `write` for the whole file instead of retrying the same patch.
- The patch is atomic: all operations are validated before any file is changed.
- This tool changes files. Use `read`, `grep`, or `glob` for inspection operations.
