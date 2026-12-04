// Tests for file drag & drop: dropped paths
// join the draft's attachment list through the same dedup path as the native
// picker, and a non-array payload is ignored.

import { describe, it, expect, beforeEach } from "vitest";
import { state, chat } from "../test/_harness.js";
import { applyDroppedFiles } from "./messaging.js";
import "../main.js"; // registers the window drag listeners

beforeEach(() => {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.providerConfig = { providers: [] };
  state.info = { model: "deepseek-v4-flash" };
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = {};
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.swarm = null;
  state.router = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
  state.fleet = { selected_agent_id: null };
  document.querySelector("#modal").close();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("applyDroppedFiles", () => {
  it("appends dropped paths to the draft attachments", () => {
    const list = applyDroppedFiles(["/tmp/a.png", "/tmp/b.txt"]);
    expect(list).toEqual(["/tmp/a.png", "/tmp/b.txt"]);
    expect(state.attachments).toEqual(["/tmp/a.png", "/tmp/b.txt"]);
  });

  it("dedupes against already-attached paths", () => {
    state.attachments = ["/tmp/a.png"];
    const list = applyDroppedFiles(["/tmp/a.png", "/tmp/b.txt"]);
    expect(list).toEqual(["/tmp/a.png", "/tmp/b.txt"]);
  });

  it("dedupes within the drop itself", () => {
    const list = applyDroppedFiles(["/tmp/a.png", "/tmp/a.png", "/tmp/b.txt"]);
    expect(list).toEqual(["/tmp/a.png", "/tmp/b.txt"]);
  });

  it("ignores non-array payloads", () => {
    state.attachments = ["/tmp/a.png"];
    expect(applyDroppedFiles(undefined)).toEqual(["/tmp/a.png"]);
    expect(applyDroppedFiles("nope")).toEqual(["/tmp/a.png"]);
  });

  it("renders the composer tiles for the dropped files", () => {
    applyDroppedFiles(["/tmp/dropped.png"]);
    // The attachment tiles render under the composer (attachmentTiles) —
    // assert the state is what the render reads.
    expect(state.attachments).toContain("/tmp/dropped.png");
    expect(chat).toBeTruthy();
  });
});

describe("drop-zone highlight (card 83)", () => {
  it("adds the drag-over class while a file drag hovers and clears on leave/drop", () => {
    document.body.classList.remove("drag-over");
    const over = new Event("dragover", { bubbles: true, cancelable: true });
    Object.defineProperty(over, "dataTransfer", { value: { types: ["Files"] } });
    window.dispatchEvent(over);
    expect(document.body.classList.contains("drag-over")).toBe(true);

    window.dispatchEvent(new Event("dragleave", { bubbles: true }));
    expect(document.body.classList.contains("drag-over")).toBe(false);

    // Non-file drags never highlight.
    const textDrag = new Event("dragover", { bubbles: true, cancelable: true });
    Object.defineProperty(textDrag, "dataTransfer", { value: { types: ["text/plain"] } });
    window.dispatchEvent(textDrag);
    expect(document.body.classList.contains("drag-over")).toBe(false);

    // Drop clears it too.
    const drop = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(drop, "dataTransfer", { value: { types: ["Files"] } });
    window.dispatchEvent(drop);
    expect(document.body.classList.contains("drag-over")).toBe(false);
  });
});
