Search the web and return ranked results as text.

- `query` is the search query (required).
- `max_results` caps the number of hits (1-10; defaults to the configured value).
- Each result is `title / url / snippet`. Follow up with `web_fetch` on a specific URL when you need the page's full content.
- Use this for current information, recent events, or anything outside the workspace you cannot reach by a known URL.
