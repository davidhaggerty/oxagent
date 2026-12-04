// The haptic tick's contract: fire the shell command, never surface a
// failure — web mode has no shell and non-haptic Macs no-op downstream.

import { describe, expect, it } from "vitest";
import { invokeMock } from "../test/_harness.js";
import { hapticTick } from "./haptics.js";

describe("hapticTick", () => {
  it("fires the shell command and swallows the rejection", () => {
    invokeMock.mockRejectedValueOnce(new Error("web mode: unknown command"));
    expect(() => hapticTick()).not.toThrow();
    expect(invokeMock).toHaveBeenCalledWith("haptic_tick");
  });
});
