Semantic code navigation via a language server (rust-analyzer for Rust).

- `operation` is one of `goToDefinition`, `goToImplementation`, `findReferences`, `hover`, `documentSymbol`, `workspaceSymbol`, `callHierarchy`.
- `path` (workspace-relative or absolute), `line`, `character` are 1-indexed and required for the position-based ops.
- `query` is the symbol search string for `workspaceSymbol`.
- `callHierarchy` (position-based) reports who calls the symbol under the cursor (`Incoming calls`) and who it calls (`Outgoing calls`).
- Use this when `repo_map` + `grep` aren't enough: finding all callers of a function, resolving through macros/trait impls, getting a symbol's type/signature.
- If no language server is available (e.g. rust-analyzer not installed), the tool returns a "no server" message — fall back to `read`/`grep`/`repo_map`.
