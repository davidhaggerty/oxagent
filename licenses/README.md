# Dependency notice sources

`scripts/generate-notices.mjs` collects the locked Rust dependency graphs for all
release targets and combines their license texts with the frontend notices
and the licenses for libraries embedded in benchmark fixtures. Keep the
fixture license files beside the vendored code in the source tree and in the
built-in scaffold so archived cell artifacts carry them too.

Some published Rust packages omit their original license or copyright files.
`overrides.json` identifies those exact package versions and records immutable
upstream URLs, local copies under `upstream/`, and SHA-256 checksums. The generator
checks the copies before including them and fails when a new package needs review.
Review the package's own upstream revision before adding an override; do not
substitute a generic license template for an original copyright notice.

The generated bundle is
`apps/oxagent-desktop-tauri/src/third-party-notices.txt`. Regenerate it using
`cargo-about` 0.9.2, then run the generator with `--check`.
