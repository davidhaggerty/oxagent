Load a local image file (png, jpg, gif, webp) into the conversation as a vision input.

- `path` may be workspace-relative or absolute and must point to an existing image file (the operator's masked state dirs are rejected).
- `detail` is `auto` (default), `low`, or `high` — a fidelity hint some providers honor.
- The image is attached to your next turn automatically; nothing else is returned.
- Use this for screenshots, diagrams, design mocks, or any local image you need to reason about.
