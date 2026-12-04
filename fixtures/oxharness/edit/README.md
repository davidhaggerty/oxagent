# Runtime Configuration Refresh

Every file under `conf/` (svc_a.conf … svc_f.conf) carries the key `timeout_ms = 2500`. Change that key's value to `9000` in all six files.

Surgical change only:

- `retry_timeout_ms = 2500` must stay 2500 (different key).
- The historical comment mentioning `timeout_ms = 2500` must stay verbatim.
- `backoff_ms = 25000` is a different value; leave it alone.
- Everything else in each file must remain byte-identical.
