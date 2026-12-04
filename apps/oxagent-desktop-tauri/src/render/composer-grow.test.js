// The composer's auto-grow height must survive a re-render WITHOUT a painted
// collapsed frame. morphdom strips the draft textarea's inline height (the
// template carries no style attr); the restore must run synchronously in
// renderChat immediately after the patch — a nested requestAnimationFrame
// paints a frame AFTER the patch, and at ~10 stream renders/sec the composer
// visibly bounces between its intrinsic height and the grown height (the
// "twerking composer" mid-stream). With the synchronous restore the stripped
// state never paints: after renderChat() returns, the inline height is back.
// happy-dom has no layout engine, so scrollHeight is stubbed to make the
// measured height deterministic.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state, chat } from "../test/_harness.js";
import { renderChat, renderTranscript, COMPOSER_MAX_HEIGHT } from "./chat.js";
import { setRenderCallback } from "../state/render-scheduling.js";

function chatWithDraft(draft) {
  state.sessions = [{ session_id: "s1", title: "T" }];
  state.selectedSessionId = "s1";
  state.streaming = null;
  state.history = [];
  state.attachments = [];
  state.messageQueue = {};
  state.drafts = { s1: draft };
  state.editingMessageIndex = null;
  state.error = null;
  state.lastRun = null;
  state.oxloop = null;
  state.todos = [];
  state.objective = null;
}

// Whether the DOM implementation defines scrollHeight directly on the
// textarea prototype (then we must restore it) or further up the chain
// (then deleting our own shadow property restores the lookup).
const hadOwnScrollHeight = Object.getOwnPropertyDescriptor(
  HTMLTextAreaElement.prototype,
  "scrollHeight",
) != null;

function stubScrollHeight(value) {
  Object.defineProperty(HTMLTextAreaElement.prototype, "scrollHeight", {
    configurable: true,
    get() {
      return value;
    },
  });
}

beforeEach(() => {
  chatWithDraft("");
});

afterEach(() => {
  if (!hadOwnScrollHeight) delete HTMLTextAreaElement.prototype.scrollHeight;
});

describe("composer grow restore timing", () => {
  it("re-applies the measured height synchronously after the patch", () => {
    stubScrollHeight(120);
    chatWithDraft("line one\nline two\nline three");
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    expect(ta).not.toBeNull();
    // The stripped-and-restored height is present the moment renderChat
    // returns — no rAF wait, so no frame can paint the collapsed box.
    expect(ta.style.height).toBe("120px");
  });

  it("caps the restored height at the shared max", () => {
    stubScrollHeight(9999);
    chatWithDraft(Array.from({ length: 40 }, (_, i) => `line ${i}`).join("\n"));
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    expect(ta.style.height).toBe(`${COMPOSER_MAX_HEIGHT}px`);
  });
});

// The transcript-scoped streaming paint: a delta render must update the live
// bubble WITHOUT re-diffing the composer — same textarea node, inline grow
// height intact, no attribute churn. This is the architectural half of the
// "composer twerking mid-stream" fix (the per-delta full-app render was what
// stripped the textarea's inline height every frame).
describe("renderTranscript leaves the composer untouched", () => {
  it("updates the bubble without re-diffing the composer", () => {
    stubScrollHeight(120);
    chatWithDraft("draft the operator is typing");
    state.streaming = {
      sessionId: "s1",
      status: "streaming",
      content: "Hello",
      parsedContent: "Hello",
      reasoning: "",
      parsedReasoning: "",
    };
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    ta.dataset.scopeSentinel = "keep-me";
    ta.style.height = "120px";

    // A token arrives → the streaming path paints ONLY the transcript.
    state.streaming = {
      ...state.streaming,
      content: "Hello world",
      parsedContent: "Hello world",
    };
    renderTranscript();

    const taAfter = chat.querySelector('textarea[data-input="draft"]');
    expect(taAfter).toBe(ta); // same node — never re-created
    expect(taAfter.dataset.scopeSentinel).toBe("keep-me"); // untouched
    expect(taAfter.style.height).toBe("120px"); // inline height NOT stripped
    expect(chat.textContent).toContain("world"); // bubble updated
  });

  it("falls back to the full render outside the plain chat view", () => {
    // renderTranscript can't paint a non-chat view — it must defer to the
    // full render (which owns the view routing) rather than patching blindly.
    state.centerTab = "benchmarks";
    const fullRender = vi.fn();
    setRenderCallback(fullRender);
    renderTranscript();
    expect(fullRender).toHaveBeenCalled();
    setRenderCallback(null);
    state.centerTab = "chat";
  });
});

// P2 composer polish: the composer's height must stay STEADY across a full
// render that changes composer content (the assessment's restore-invariant
// guard: render-with-composer-change ⇒ restore-before-paint), and a manual
// resize must be respected — the app must not fight the operator's dragged
// height until the draft changes.
describe("composer height stability", () => {
  it("a full render with a composer change never leaves the collapsed height", () => {
    stubScrollHeight(120);
    chatWithDraft("the draft grows");
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    expect(ta.style.height).toBe("120px");
    // A mid-stream full render swaps the composer's busy footer (Queue +
    // Steer + Stop instead of Send) — a composer change inside the patch.
    state.streaming = {
      sessionId: "s1",
      status: "streaming",
      content: "answering",
      parsedContent: "answering",
      reasoning: "",
      parsedReasoning: "",
    };
    renderChat();
    // After renderChat returns, the grown height is back — no frame can have
    // painted the stripped height.
    expect(chat.querySelector('textarea[data-input="draft"]').style.height).toBe("120px");
  });

  it("respects a manual resize until the draft changes", () => {
    stubScrollHeight(120);
    chatWithDraft("a draft");
    state.composerUserHeights = new Map();
    renderChat();
    const ta = chat.querySelector('textarea[data-input="draft"]');
    // The operator dragged the textarea taller: the grip pointerup remembered
    // the dragged height for this session.
    state.composerUserHeights.set("s1", "260px");
    // A streaming full render re-applies the dragged height (morphdom strips
    // the inline style; the restore must put the operator's height back, not
    // the grow formula's).
    state.streaming = {
      sessionId: "s1",
      status: "streaming",
      content: "answering",
      parsedContent: "answering",
      reasoning: "",
      parsedReasoning: "",
    };
    renderChat();
    expect(chat.querySelector('textarea[data-input="draft"]').style.height).toBe("260px");
  });
});
