Edit an existing file by replacing one exact string; `read` it first to get
the exact text. After a successful edit, `read` the file again before the
next edit — the content has changed.

`old_string` must match the file exactly, including whitespace (minor
line-ending or indentation drift is normalized automatically) and exactly
once — on multiple matches the edit fails with the count, so add surrounding
context or set `replace_all: true` to replace every occurrence. Replacing
most of a file is rejected as a likely mistake; use `write` for full rewrites
or new files. Changed files are auto-linted and findings are appended to the
result.
