# OxAgent Tauri Desktop

Plain JavaScript Tauri desktop interface for OxAgent.

```bash
npm install
npm run dev
```

Development and production builds include the current workspace `oxagent`
release binary. Launching the app starts that gateway when one is not already
running and stops only the gateway process it started.

Working on this half? Its agent instructions live in
[`AGENTS.md`](./AGENTS.md) — build/test commands, the frontend render contract,
the Rust shell, and the gateway dev loop.
