#!/usr/bin/env node
// Minimal stdio MCP server for the drill fixture:
// newline-delimited JSON-RPC 2.0, one read-only tool (`ping`), zero
// dependencies. Wired into the isolated drill config by
// scripts/make-isolated-config.sh so drills exercise a REAL mcp__drill__ping
// row end to end — the gateway spawns this process at generation build,
// completes the initialize handshake, lists the tool, and the fixture
// provider's "mcp please" beat dispatches a call against it.

import { createInterface } from "node:readline";

const SERVER_INFO = { name: "drill-fixture", version: "0.1.0" };

const TOOLS = [
  {
    name: "ping",
    description: "Fixture tool: answers 'pong from the drill MCP fixture'.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
];

function reply(id, result) {
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", id, result })}\n`);
}

const lineReader = createInterface({ input: process.stdin });
lineReader.on("line", (line) => {
  const text = line.trim();
  if (!text) return;
  let message;
  try {
    message = JSON.parse(text);
  } catch {
    return; // not JSON — ignore the line; a broken server surfaces as a failed status row
  }
  const { id, method, params } = message;
  switch (method) {
    case "initialize":
      // The client's revision comes back echoed; it is not load-bearing here
      // (only tools are consumed), but well-behaved negotiation starts it.
      reply(id, {
        protocolVersion: params?.protocolVersion || "2025-06-18",
        capabilities: { tools: {} },
        serverInfo: SERVER_INFO,
      });
      break;
    case "tools/list":
      reply(id, { tools: TOOLS });
      break;
    case "tools/call": {
      // `delay_ms` (≤ 5000) holds the call in flight so drills can sample the
      // RUNNING row mid-call (the sweep-unit beat); the default answers fast.
      const delayMs = Math.min(Number(params?.arguments?.delay_ms) || 0, 5000);
      const answer = () => reply(id, { content: [{ type: "text", text: "pong from the drill MCP fixture" }] });
      if (delayMs > 0) setTimeout(answer, delayMs);
      else answer();
      break;
    }
    default:
      if (id !== undefined) {
        process.stdout.write(
          `${JSON.stringify({ jsonrpc: "2.0", id, error: { code: -32601, message: `method not found: ${method}` } })}\n`,
        );
      }
      // Notifications (no id): acknowledged by silence.
  }
});
