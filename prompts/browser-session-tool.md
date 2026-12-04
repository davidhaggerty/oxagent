Run one ordered, multi-step headless browser session. Use this for JavaScript-heavy sites, forms, and single-page apps.

- `actions` is an ordered list executed in one session. Every item must include an `action` value such as `navigate`, `click`, `type`, `extract_text`, `screenshot`, or `evaluate`.
- `timeout_seconds` sets the default per-action timeout and defaults to 20.
- `viewport_width` and `viewport_height` set the browser viewport and default to 1920 by 1080.
