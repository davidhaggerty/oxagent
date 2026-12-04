Render an HTML file in a hermetic headless browser and report whether it actually works — the way to check your own page before claiming it renders.

A syntax gate parses every `<script>` body first (the parse errors that produce blank pages), then the page loads offline: libraries must resolve to files in the workspace, so a CDN import fails here.

Returns `ok`, `blank`, `syntax_error`, and `console_errors`. `ok: false` means fix the reported error, re-read the file, and call again. `screenshot: true` attaches the rendered frame so you can see what it drew.
