Render an HTML file in a hermetic headless browser and report whether it actually works — the way to check your own page before claiming it renders.

A syntax gate parses every `<script>` body first (the parse errors that produce blank pages), then the page loads offline: libraries must resolve to files in the workspace, so a CDN import fails here.

Returns `ok`, `blank`, `syntax_error`, `console_errors`, and `warnings`. `ok: false` means fix what the output names and call again. `screenshot: true` attaches the rendered frame.

- `UNVERIFIED` (`inconclusive: true`) is not a verdict: the browser produced no frame inside its budget. Its console lines are still real evidence. Re-checking unchanged bytes returns this same answer — shorten what the page does on its first frame, or fix an error it names, instead of retrying.
- `cached: true` means the file is byte-identical to an earlier check and its verdict was replayed; edit the file for a fresh one.
- `warnings` never decide `ok` — they are console output the page logged itself, worth reading when the page paints but looks wrong.
