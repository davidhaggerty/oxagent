# Secret metadata model — design notes

> **Status:** implemented. This page records the design the shipped code
> follows: how provider secrets are reported to clients without reading the
> OS keychain. Where this page and the code disagree, the code is the truth.

## Why this exists

Opening the desktop app (`npm run dev`) spammed the user with macOS keychain
prompts. Root cause: the gateway's `provider_config_payload()` resolved
`keyring:` secrets on **every** request (`secret_configured()` /
`secret_hint()` → `resolve_secret_ref()` → `keychain read`), and the desktop
frontend polls `/api/v1/provider-config` every 60s + on boot. Each `keyring:`
provider → 2 prompts every 60s.

## The fix in one sentence

Move to **metadata-only UI status**: the status path reads a persisted
non-secret `secret_configured: bool` flag + a prefix-derived category label,
and never touches the OS keychain. The actual secret is resolved lazily only
when a real provider request needs it, held in a zeroizing wrapper.

## Architecture

### Data flow

```
UI poll (every 60s)
  └─ GET /api/v1/provider-config
       └─ provider_config_payload()
            ├─ api_key_configured = ProviderConfig.secret_configured   ← persisted flag, NO keychain
            └─ api_key_hint        = secret_category_hint(ref)         ← "keyring"/"env"/None, NO keychain

Real request (chat/benchmark)
  └─ OpenAIProvider::api_key()   ← the ONLY keychain read on the request path
       ├─ inline_api_key (SecretString) fast path, never keychain
       └─ resolve_secret_ref() lazy, cached in resolved_api_key (SecretString)
```

### Write-driven reconciliation

`secret_configured` is flipped only by OxAgent-driven keychain mutations:

| Operation | What happens | Flag becomes |
|---|---|---|
| Upsert with plaintext `api_key` | `set_secret_ref()` writes keychain | `true` |
| Upsert ref-only (`api_key_ref`, no plaintext) | no keychain touch | preserved from prior |
| Upsert with `preserve_api_key` | no keychain touch | preserved from prior |
| Delete provider / clear key | `delete_secret_ref()` removes entry | `false` |

External keychain edits (out-of-band) are **not** reflected until the next
OxAgent-driven write or restart. This is intentional — it keeps the poll path
keychain-free. (See "Future work" for an optional boot-time reconciliation.)

### Where the secret lives at rest

- `OpenAIProvider.resolved_api_key: Mutex<Option<SecretString>>` — lazy cache.
- `OpenAIProvider.inline_api_key: Option<SecretString>` — for the OpenAI proxy.
- `secrecy::SecretString` (= `SecretBox<Zeroizing<str>>`): zeroizes on drop,
  redacted `Debug`. `api_key()` is the **single declassify boundary** — it
  returns a plain `String` and calls `expose_secret()` only inside itself.
  `build_headers()` / `health_check()` consume that `String` and never see the
  wrapped secret.

## Cross-platform backends

`crates/llm-providers/Cargo.toml`:

| OS | Backend | keyring feature |
|---|---|---|
| macOS | Keychain Services | `apple-native` |
| Windows | Credential Manager | `windows-native` |
| Linux | Secret Service (D-Bus) | `linux-native-sync-persistent` + `crypto-rust` |

**Before this change, Linux had NO keyring feature** — it fell back to an
in-memory mock store (keys vanished on restart). Now it uses the real Secret
Service. `crypto-rust` = pure-Rust crypto, no system OpenSSL, so it builds on
headless CI.

**Headless Linux (no Secret Service):** reads return
`SecretStoreError::Unavailable`, not a crash. The error taxonomy (below) keeps
this distinct from `Missing` / `Locked`.

## Error taxonomy (`SecretStoreError`)

`crates/llm-providers/src/secrets.rs`. Maps `keyring::Error` 3.6.3 variants:

| keyring variant | SecretStoreError | Request-path mapping |
|---|---|---|
| `NoEntry` | `Missing` | `Error::Config` (soft — local provider may have no key) |
| `NoStorageAccess` | `Locked` | `Error::Config` (soft) |
| `PlatformFailure` | `Unavailable` | `Error::Secret` (hard) |
| `Ambiguous` | `PermissionDenied` | `Error::Secret` (hard) |
| `BadEncoding`/`TooLong`/`Invalid` | `Other` | `Error::Secret` (hard) |

Never collapse `Missing` vs `Locked` vs `Unavailable` — they're different
situations the UI may want to distinguish.

## Requirements traceability (user's 10-item spec)

1. ✅ Native OS store per platform (table above).
2. ✅ Status path never reads the secret — persisted flag + category label only.
3. ✅ Secret resolved only on real API requests (`OpenAIProvider::api_key`).
4. ✅ Resolved value in the existing per-provider cache, not a global one.
5. ✅ Provider cache is `SecretString` (zeroizing, redaction-safe).
6. ✅ Cache invalidated when secret replaced/deleted (write-driven flag flips).
7. ✅ No key/prefix/suffix/reversible hint exposed via provider-config.
8. ✅ Error taxonomy distinguishes Unavailable / Locked / PermissionDenied / Missing.
9. ✅ Test `test_provider_config_projection_is_metadata_only` proves zero secret reads on status/poll.
10. ✅ No macOS keychain ACL weakening / "allow all apps".

## Files changed

- `crates/llm-providers/src/secrets.rs` — `SecretStoreError`, `secret_category_hint`,
  `delete_secret_ref -> Result<bool>`, removed `secret_configured`/`secret_hint`/
  global value-cache. Full rewrite.
- `crates/llm-providers/src/types.rs` — added `secret_configured: bool` to
  `ProviderConfig` (`#[serde(default)]`, `skip_serializing_if = "is_false"`).
- `crates/llm-providers/src/openai.rs` — `SecretString` cache + inline fields,
  narrow-expose `api_key()`.
- `crates/llm-providers/src/lib.rs` — updated re-exports.
- `crates/llm-providers/Cargo.toml` — `secrecy`, Linux keyring backend.
- `crates/shared/src/error.rs` — added `Error::Secret(String)`.
- `crates/gateway/src/http/provider_config.rs` — metadata-only projection,
  write-driven flag in `resolved_api_key_ref -> (ref, flag)`.
- `crates/config/src/schema.rs` — `secret_configured: false` in default config.
- `docs/config-reference.md` — documentation note.
- Tests: secrets.rs (taxonomy + category), gateway (zero-read regression guard).

## NOT changed (deliberate scope)

- **`/v1/models` + chat proxy** still call `resolve_secret_ref` per-request.
  These are on-demand (genuine request traffic), NOT on the 60s poll, so they
  don't cause spam. `/api/v1/info` uses the cached `cached_available_models_snapshot`
  (no resolve). Leaving as-is for this PR.
- **No frontend/`api.js` change** — response shape (`api_key_configured` bool +
  `api_key_hint` string) preserved; only the source changed.
- **No SQLite change** — `secret_configured` is TOML config, not a DB column.

## The `file:` backend (added later — no-prompt default)

The metadata model above fixed the *poll-path* prompt spam, but a second prompt
source remained: **macOS keychain ACLs are bound to the binary's code signature,
which changes every `cargo build`.** So even with one read-per-provider-per-process,
dev rebuilds re-prompted. The fix: a `file:` backend that stores keys in a 0600
`secrets.json` in the OxAgent config dir — the same no-prompt-at-rest model as
`~/.aws/credentials`, `~/.kube/config`, `~/.npmrc`.

- **`file:<name>`** is now the **default** for newly-saved keys (`provider_api_key_ref_file`).
  `keyring:` and `env:` still work; existing refs are untouched.
- **`oxagent secrets migrate`** moves OxAgent-owned keychain entries to the file
  store in one pass (one last round of prompts), rewriting `config.toml` refs.
- **Also fixed:** `OpenAIProvider::with_temperature` dropped the resolved-key
  cache on clone (`Mutex::new(None)`), which re-prompted per task in a
  benchmark run that set a temperature override. The cache is now carried over.

The file store writes atomically (temp + rename) with explicit 0600 on Unix;
on Windows the file ACL inherits the user-only parent dir. Key names are
validated to `[A-Za-z0-9._-/]` and reject `..`/empty components (path-traversal
safe, though the value is a JSON key, not a path component).


## Future work (optional, out of scope)

- **Boot-time reconciliation read:** one keychain read per keyring entry at
  gateway startup, so out-of-band-configured keys (setup wizard, external tool)
  show as configured without waiting for an OxAgent write. Tradeoff: one prompt
  per key at boot. Currently write-driven only.
- **Propagate `SecretString` fully:** return `Zeroizing<String>` from
  `api_key()` so callers never hold a plain `String`. Higher blast radius
  (touches `build_headers`/`health_check`/inline path). Narrow-expose chosen
  for this PR.
- **Surface `SecretStoreError` category to the UI** so "locked" vs "never
  configured" render distinctly in the providers panel.

## Verification

```
cargo fmt --all && cargo check --workspace \
  && cargo clippy --workspace --all-targets -- -D warnings \
  && cargo test --workspace
```
All green: 384 tests, 0 failures, 0 clippy warnings.
