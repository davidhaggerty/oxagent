// Tests for the Always-Allowed Commands modal (render/approved-prefixes.js):
// lists the session's grant prefixes one code line each, states the lifetime
// honestly, offers Clear all only when grants exist, and escapes prefixes.

import { describe, it, expect, beforeEach } from "vitest";
import { modal } from "../test/_harness.js";
import { approvedPrefixesModal } from "./approved-prefixes.js";
import { closeModal } from "./_internal.js";

beforeEach(() => {
  if (modal.open) closeModal();
  document.querySelector("#modalContent").innerHTML = "";
});

describe("approvedPrefixesModal", () => {
  it("lists every prefix as a code line with the count in the subtitle", () => {
    approvedPrefixesModal(["npm test *", "cargo check *"], { sessionId: "s1" });
    const content = modal.querySelector("#modalContent");
    expect(content.textContent).toContain("Always-Allowed Commands");
    expect(content.textContent).toContain("2 prefixes");
    const rows = content.querySelectorAll(".approval-prefix-row code");
    expect(rows.length).toBe(2);
    expect(rows[0].textContent).toBe("npm test *");
    expect(content.querySelector('[data-action="clear-approved-prefixes"]')).not.toBeNull();
  });

  it("omits Clear all and shows the empty state when there are no grants", () => {
    approvedPrefixesModal([], { sessionId: "s1" });
    const content = modal.querySelector("#modalContent");
    expect(content.textContent).toContain("No always-allow grants");
    expect(content.querySelector('[data-action="clear-approved-prefixes"]')).toBeNull();
  });

  it("escapes prefixes so markup cannot inject", () => {
    approvedPrefixesModal(["<img src=x onerror=alert(1)>"], { sessionId: "s1" });
    const content = modal.querySelector("#modalContent");
    expect(content.querySelector("img")).toBeNull();
    expect(content.querySelector(".approval-prefix-row code").textContent).toBe("<img src=x onerror=alert(1)>");
  });

  it("survives a null payload", () => {
    approvedPrefixesModal(null, { sessionId: "s1" });
    expect(modal.querySelector("#modalContent").textContent).toContain("No always-allow grants");
  });
});
