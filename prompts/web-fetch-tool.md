Fetch one absolute HTTP(S) URL as readable text, selected HTML text, raw HTML, or JSON.

- `url` must be an absolute HTTP(S) URL.
- `format` is `text`, `html`, or `json` and defaults to `text`.
- `selector` is optional and is used only for CSS text extraction.
- Keep `max_chars` bounded. `headers` is an optional string-to-string map.
- A non-2xx answer is an error that names the status and the URL:
  a 4xx says the request (usually the URL) is wrong — fix it before
  retrying; a 5xx says the server failed — retrying later may help.
- Keyless endpoints rate limit aggressively (429, or 403 with a
  rate-limit header). The error names the host's asked-for wait:
  never retry before it elapses, retry at most once, then switch to
  `web_search` or a different source. A host still inside its wait
  refuses immediately with the time left — that is not a malfunction.
