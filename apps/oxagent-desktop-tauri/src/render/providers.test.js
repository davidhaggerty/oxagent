import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { invokeMock, modal, parse, state } from "../test/_harness.js";

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue("{}");
  state.providerConfig = { providers: [] };
});

describe("thinking-level select (profile knob)", () => {
  // The knob stores the runtime's six levels; a dialect whose wire lacks one
  // folds it at emission, so Max must always be offered — and a stored max
  // must render as selected Max, not fall back to the first option.
  it("offers all six levels and marks a stored max selected", async () => {
    const { thinkingLevelOptions } = await import("./providers.js");
    const node = parse(`<select>${thinkingLevelOptions("max")}</select>`);
    expect([...node.querySelectorAll("option")].map((o) => o.value))
      .toEqual(["", "off", "minimal", "low", "medium", "high", "max"]);
    expect(node.querySelector('option[value="max"]').hasAttribute("selected")).toBe(true);
  });

  it("leaves the knob unset when the profile stores nothing", async () => {
    const { thinkingLevelOptions } = await import("./providers.js");
    const node = parse(`<select>${thinkingLevelOptions(null)}</select>`);
    expect(node.querySelector("option").selected).toBe(true);
    expect(node.querySelector("option").textContent).toContain("Unset");
  });
});

describe("thinking-style select (Auto-first)", () => {
  // The old select listed ten wire dialects as peers, so the one row that
  // matters — Auto — was buried and the rest read as competing choices.
  it("labels Auto with the resolved dialect and groups the rest", async () => {
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm({
      agent_id: "gpt",
      model: "gpt-5.2",
      api_mode: "responses",
      thinking_style: "responses_effort",
      thinking_style_pin: null,
    })).querySelector("form");
    const select = form.querySelector('[name="thinking_style"]');
    const options = [...select.querySelectorAll("option")];
    expect(options[0].value).toBe("");
    expect(options[0].hasAttribute("selected")).toBe(true);
    expect(options[0].textContent).toContain("OpenAI Responses — reasoning.effort object");
    expect(options[1].value).toBe("none");
    expect(options[1].textContent).toContain("Off");
    expect([...select.querySelectorAll("optgroup")].map((group) => group.label)).toEqual([
      "Detected for this endpoint",
      "Other provider dialects",
    ]);
    const detected = select.querySelector('optgroup[label="Detected for this endpoint"]');
    expect([...detected.querySelectorAll("option")].map((option) => option.value)).toEqual(["responses_effort"]);
  });

  it("says nothing is sent when detection recognizes no dialect", async () => {
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm({ agent_id: "local", model: "qwen-4b", thinking_style: "none", thinking_style_pin: null })).querySelector("form");
    const select = form.querySelector('[name="thinking_style"]');
    expect(select.querySelector("option").textContent).toContain("nothing sent");
    // No detected family → one plain group holding every dialect.
    expect([...select.querySelectorAll("optgroup")].map((group) => group.label)).toEqual(["Thinking dialects"]);
  });

  it("keeps the GLM 5.3 dialect pinnable and selects the stored pin", async () => {
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm({ agent_id: "glm", model: "glm-5.3", thinking_style_pin: "glm_effort", thinking_style: "glm_effort" })).querySelector("form");
    const select = form.querySelector('[name="thinking_style"]');
    const selected = [...select.querySelectorAll("option")].filter((option) => option.hasAttribute("selected"));
    expect(selected.map((option) => option.value)).toEqual(["glm_effort"]);
  });

  it("orders the connection select by the wire mode it speaks", async () => {
    const { thinkingStyleOptions } = await import("./providers.js");
    const select = parse(`<select>${thinkingStyleOptions({ pin: "", apiMode: "responses" })}</select>`);
    const first = select.querySelector("optgroup");
    expect(first.label).toBe("Detected for this endpoint");
    expect([...first.querySelectorAll("option")].map((option) => option.value)).toEqual(["responses_effort"]);
  });

  it("offers every ThinkingStyle wire id the runtime can store", async () => {
    // The select is the only pin surface: a style the enum stores but the
    // list omits is unpinnable (responses_effort sat in that gap once).
    const { thinkingStyleOptions } = await import("./providers.js");
    const source = readFileSync(join(process.cwd(), "../../crates/llm-providers/src/thinking.rs"), "utf8");
    const asStr = source.slice(source.indexOf("pub fn as_str(self)"), source.indexOf("pub fn parse("));
    const wireIds = [...asStr.matchAll(/=> "([a-z_]+)"/g)].map((match) => match[1]);
    expect(wireIds.length).toBeGreaterThan(5);
    const select = parse(`<select>${thinkingStyleOptions({ pin: "" })}</select>`);
    const offered = new Set([...select.querySelectorAll("option")].map((option) => option.value));
    for (const wireId of wireIds) {
      expect(offered.has(wireId), wireId).toBe(true);
    }
  });
});

describe("per-profile stream output cap", () => {
  const baseSave = {
    agent_id: "worker",
    display_name: "Worker",
    base_url: "http://localhost:1234/v1",
    api_key: "",
    model: "qwen-4b",
    preset: "lm_studio",
    temperature: "0",
    timeout_seconds: "60",
    max_retries: "3",
    max_iterations: "15",
    max_history_window: "20",
    max_tool_output_chars: "2000",
    system_prompt_ids: [],
  };

  it("saves zero as a cap and blank as inheritance", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm({ agent_id: "worker", model: "qwen-4b", turn_text_char_cap: 0 })).querySelector("form");
    expect(form.querySelector('[name="turn_text_char_cap"]').value).toBe("0");
    for (const [input, expected] of [["0", 0], ["2000000", 2000000], ["", null]]) {
      invokeMock.mockClear();
      await saveProvider(form, { ...baseSave, turn_text_char_cap: input });
      const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
      expect(JSON.parse(request[1].body).turn_text_char_cap).toBe(expected);
    }
  });

  it("renders the cap input — blank by default, prefilled when the profile sets one", async () => {
    const { providerForm } = await import("./providers.js");
    const blank = parse(providerForm());
    const blankInput = blank.querySelector('[name="stream_output_char_cap"]');
    expect(blankInput).not.toBeNull();
    expect(blankInput.value).toBe("");

    const raised = parse(providerForm({ stream_output_char_cap: 600000 }));
    expect(raised.querySelector('[name="stream_output_char_cap"]').value).toBe("600000");
  });

  it("sends null to clear and the typed value to set", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "worker", model: "qwen-4b" }));
    const form = node.querySelector("form");

    await saveProvider(form, { ...baseSave, stream_output_char_cap: "" });
    let request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
    expect(JSON.parse(request[1].body).stream_output_char_cap).toBeNull();

    invokeMock.mock.calls.length = 0;
    await saveProvider(form, { ...baseSave, stream_output_char_cap: "600000" });
    request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
    expect(JSON.parse(request[1].body).stream_output_char_cap).toBe(600000);
  });
});

describe("per-profile stream stall timeout", () => {
  const baseSave = {
    agent_id: "worker",
    display_name: "Worker",
    base_url: "http://localhost:1234/v1",
    api_key: "",
    model: "qwen-4b",
    preset: "lm_studio",
    temperature: "0",
    timeout_seconds: "60",
    max_retries: "3",
    max_iterations: "15",
    max_history_window: "20",
    max_tool_output_chars: "2000",
    system_prompt_ids: [],
  };

  it("renders the stall input — blank by default, prefilled when the profile sets one", async () => {
    const { providerForm } = await import("./providers.js");
    const blank = parse(providerForm());
    const blankInput = blank.querySelector('[name="stream_stall_seconds"]');
    expect(blankInput).not.toBeNull();
    expect(blankInput.value).toBe("");

    const tightened = parse(providerForm({ stream_stall_seconds: 120 }));
    expect(tightened.querySelector('[name="stream_stall_seconds"]').value).toBe("120");
  });

  it("sends null to clear and the typed value to set", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "worker", model: "qwen-4b" }));
    const form = node.querySelector("form");

    await saveProvider(form, { ...baseSave, stream_stall_seconds: "" });
    let request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
    expect(JSON.parse(request[1].body).stream_stall_seconds).toBeNull();

    invokeMock.mock.calls.length = 0;
    await saveProvider(form, { ...baseSave, stream_stall_seconds: "120" });
    request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
    expect(JSON.parse(request[1].body).stream_stall_seconds).toBe(120);
  });

  it("rejects a value under the 30 s validation floor before the gateway call", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "worker", model: "qwen-4b" }));
    const form = node.querySelector("form");

    invokeMock.mockClear();
    state.toasts = [];
    await saveProvider(form, { ...baseSave, stream_stall_seconds: "10" });
    expect(invokeMock.mock.calls.filter(([, options]) => options?.path?.includes("/provider-config/providers/worker"))).toHaveLength(0);
    expect(state.toasts.some((t) => t.message.includes("must be between"))).toBe(true);
  });
});

describe("workspace action policy", () => {
  // The platform default is "let the model decide": a profile that never set
  // the policy prefills AND saves as auto. Forcing an initial tool action is
  // an explicit opt-in that the form must preserve verbatim.
  const baseSave = {
    agent_id: "worker",
    display_name: "Worker",
    base_url: "http://localhost:1234/v1",
    api_key: "",
    model: "qwen-4b",
    preset: "lm_studio",
    temperature: "0",
    timeout_seconds: "60",
    max_retries: "3",
    max_iterations: "15",
    max_history_window: "20",
    max_tool_output_chars: "2000",
    system_prompt_ids: [],
  };

  let providerForm;
  const selectedPolicy = (provider) =>
    parse(providerForm(provider)).querySelector('[name="tool_use_policy"]').value;

  beforeEach(async () => {
    ({ providerForm } = await import("./providers.js"));
  });

  it("prefills 'Let the model decide' unless the profile opted in", async () => {
    expect(selectedPolicy({})).toBe("auto");
    expect(selectedPolicy({ tool_use_policy: "auto" })).toBe("auto");
    expect(selectedPolicy({ tool_use_policy: "required_for_workspace_tasks" }))
      .toBe("required_for_workspace_tasks");
  });

  it("saves auto when the form carries no policy, and the opt-in verbatim", async () => {
    const { saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "worker", model: "qwen-4b" }));
    const form = node.querySelector("form");
    const workerSave = () =>
      invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));

    await saveProvider(form, { ...baseSave });
    expect(JSON.parse(workerSave()[1].body).tool_use_policy).toBe("auto");

    invokeMock.mock.calls.length = 0;
    await saveProvider(form, { ...baseSave, tool_use_policy: "required_for_workspace_tasks" });
    expect(JSON.parse(workerSave()[1].body).tool_use_policy).toBe("required_for_workspace_tasks");
  });
});

describe("provider swarm roles", () => {
  it("keeps the role out of the setup form — it is switched from the model row", async () => {
    const { providerForm } = await import("./providers.js");
    // Setting up a model is endpoint + model + key. Which side of a swarm it
    // plays is decided while picking or running it, so the form has no role
    // field to answer up front.
    expect(parse(providerForm()).querySelector('[name="role"]')).toBeNull();
    expect(parse(providerForm({ role: "small" })).querySelector('[name="role"]')).toBeNull();
  });

  it("omits the role from the save so an edit can't reset it", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "worker", role: "small", model: "qwen-4b" }));
    const form = node.querySelector("form");
    await saveProvider(form, {
      agent_id: "worker",
      display_name: "Worker",
      base_url: "http://localhost:1234/v1",
      api_key: "",
      model: "qwen-4b",
      preset: "lm_studio",
      temperature: "0",
      timeout_seconds: "60",
      max_retries: "3",
      max_iterations: "15",
      max_history_window: "20",
      max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });

    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
    expect(request).toBeDefined();
    // An absent role leaves whatever the profile already is: editing a Small
    // Brain's model must not silently promote it back to a Big Brain.
    expect("role" in JSON.parse(request[1].body)).toBe(false);
  });

  it("shows immediate progress while a provider save is in flight", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({
      agent_id: "ds_v4_pro",
      display_name: "DS V4 Pro",
      base_url: "https://openrouter.ai/api/v1",
      model: "deepseek/deepseek-v4-pro",
      role: "big",
    }));
    const form = node.querySelector("form");
    document.body.append(form);
    let finishSave;
    invokeMock.mockImplementation((_, options) => options?.path?.includes("/provider-config/providers/ds_v4_pro")
      ? new Promise((resolve) => { finishSave = resolve; })
      : Promise.resolve("{}"));

    const saving = saveProvider(form, Object.fromEntries(new FormData(form).entries()));
    const submit = form.querySelector('button[type="submit"]');
    expect(submit.disabled).toBe(true);
    expect(submit.textContent).toBe("Saving…");
    finishSave("{}");
    await saving;
    expect(submit.disabled).toBe(false);
    expect(submit.textContent).toBe("Add model");
  });

  it("renders a connection-backed profile without an editable endpoint or key", async () => {
    const { providerForm } = await import("./providers.js");
    state.providerConfig = {
      providers: [],
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
    };
    const form = parse(providerForm({ connection: "deepseek", model: "deepseek-pro" })).querySelector("form");
    expect(form.querySelector('[name="connection"] option[selected]').value).toBe("deepseek");
    expect(form.querySelector('[name="base_url"]').type).toBe("hidden");
    expect(form.querySelector('[name="api_key"]')).toBeNull();
    expect(form.textContent).toContain("The API key is stored on the connection");
  });

  it("sends the selected connection when saving a model profile", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm({ connection: "deepseek", model: "deepseek-flash" })).querySelector("form");
    await saveProvider(form, {
      agent_id: "deepseek_flash",
      display_name: "DeepSeek Flash",
      base_url: "https://api.deepseek.com/v1",
      api_key: "",
      model: "deepseek-flash",
      connection: "deepseek",
      role: "small",
      preset: "openai_compatible",
      temperature: "0",
      timeout_seconds: "60",
      max_retries: "3",
      max_iterations: "15",
      max_history_window: "20",
      max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/deepseek_flash"));
    expect(JSON.parse(request[1].body).connection).toBe("deepseek");
    expect(JSON.parse(request[1].body).api_key).toBeNull();
  });

  it("renders thinking control selects that prefill from the raw pin, not the resolved style", async () => {
    const { providerForm } = await import("./providers.js");
    // The GET payload's thinking_style is the RESOLVED style (detection
    // included); the form must prefill from the pin so a save never freezes a
    // merely-detected style in place.
    const form = parse(providerForm({ agent_id: "ocg", thinking_style_pin: null, thinking_style: "none", reasoning_effort: null, model: "deepseek-v4.1-flash" })).querySelector("form");
    expect(form.querySelector('[name="thinking_style"] option[selected]').value).toBe("");
    expect(form.querySelector('[name="reasoning_effort"] option[selected]').value).toBe("");
    const pinned = parse(providerForm({ agent_id: "ocg", thinking_style_pin: "numeric_effort", reasoning_effort: "high" })).querySelector("form");
    expect(pinned.querySelector('[name="thinking_style"] option[selected]').value).toBe("numeric_effort");
    // The Responses wire's nested dialect is pinnable alongside the others.
    expect(
      [...form.querySelectorAll('[name="thinking_style"] option')].some(
        (option) => option.value === "responses_effort",
      ),
    ).toBe(true);
    expect(pinned.querySelector('[name="reasoning_effort"] option[selected]').value).toBe("high");
  });

  it("saves a pinned thinking style and level, and clears them back on Auto/unset", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm({ agent_id: "ocg", model: "deepseek-v4.1-flash" })).querySelector("form");
    await saveProvider(form, {
      agent_id: "ocg",
      display_name: "OCG Flash",
      base_url: "https://opencode.ai/zen/go/v1",
      api_key: "",
      model: "deepseek-v4.1-flash",
      preset: "openai_compatible",
      temperature: "0",
      thinking_style: "numeric_effort",
      reasoning_effort: "medium",
      timeout_seconds: "60",
      max_retries: "3",
      max_iterations: "24",
      max_history_window: "40",
      max_tool_output_chars: "4000",
      system_prompt_ids: [],
    });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/ocg"));
    const body = JSON.parse(request[1].body);
    expect(body.thinking_style).toBe("numeric_effort");
    expect(body.reasoning_effort).toBe("medium");

    // Auto / Unset clear the stored values (the form always submits both).
    const callsBefore = invokeMock.mock.calls.length;
    await saveProvider(form, {
      agent_id: "ocg",
      display_name: "OCG Flash",
      base_url: "https://opencode.ai/zen/go/v1",
      api_key: "",
      model: "deepseek-v4.1-flash",
      preset: "openai_compatible",
      temperature: "0",
      thinking_style: "",
      reasoning_effort: "",
      timeout_seconds: "60",
      max_retries: "3",
      max_iterations: "24",
      max_history_window: "40",
      max_tool_output_chars: "4000",
      system_prompt_ids: [],
    });
    const secondPut = invokeMock.mock.calls
      .slice(callsBefore)
      .find(([, options]) => options?.path?.includes("/provider-config/providers/ocg"));
    const cleared = JSON.parse(secondPut[1].body);
    expect(cleared.thinking_style).toBeNull();
    expect(cleared.reasoning_effort).toBeNull();
  });

  it("marks the API key required for a new OpenAI provider with no key set", async () => {
    // Regression: the OpenAI preset's placeholder said "Required for OpenAI"
    // but the input had no `required` attribute, so a keyless OpenAI provider
    // submitted and only failed at first use. The browser now blocks submit.
    // providerPreset derives from base_url (api.openai.com → openai).
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm({ base_url: "https://api.openai.com/v1", api_key_configured: false })).querySelector("form");
    expect(form.querySelector('[name="api_key"]').hasAttribute("required")).toBe(true);
  });

  it("does not require the API key when one is already configured", async () => {
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm({ base_url: "https://api.openai.com/v1", api_key_configured: true })).querySelector("form");
    expect(form.querySelector('[name="api_key"]').hasAttribute("required")).toBe(false);
  });

  it("does not require the API key for local presets", async () => {
    const { providerForm } = await import("./providers.js");
    for (const baseUrl of ["http://localhost:1234/v1", "http://localhost:11434/v1", "http://localhost:8080/v1"]) {
      const form = parse(providerForm({ base_url: baseUrl, api_key_configured: false })).querySelector("form");
      expect(form.querySelector('[name="api_key"]').hasAttribute("required")).toBe(false);
    }
  });

  it("requires the API key for every named cloud preset except the generic one", async () => {
    const { providerForm } = await import("./providers.js");
    const cloudUrls = {
      openai: "https://api.openai.com/v1",
      deepseek: "https://api.deepseek.com/v1",
      openrouter: "https://openrouter.ai/api/v1",
      glm: "https://api.z.ai/api/paas/v4",
    };
    for (const baseUrl of Object.values(cloudUrls)) {
      const form = parse(providerForm({ base_url: baseUrl, api_key_configured: false })).querySelector("form");
      expect(form.querySelector('[name="api_key"]').hasAttribute("required")).toBe(true);
    }
    // The generic escape hatch stays key-optional.
    const form = parse(providerForm({ base_url: "https://llm.example.net/v1", api_key_configured: false })).querySelector("form");
    expect(form.querySelector('[name="api_key"]').hasAttribute("required")).toBe(false);
  });
});

describe("provider presets", () => {
  it("carries the full named-provider catalog with wire modes", async () => {
    const { presetDefaults } = await import("./providers.js");
    expect(presetDefaults("openai_responses")).toMatchObject({
      baseUrl: "https://api.openai.com/v1", apiMode: "responses", keyRequired: true, providerType: "cloud",
    });
    expect(presetDefaults("unknown_vendor").name).toBe("OpenAI-compatible");
    expect(presetDefaults("deepseek")).toMatchObject({
      baseUrl: "https://api.deepseek.com/v1", apiMode: "chat_completions", keyRequired: true,
    });
    expect(presetDefaults("openrouter")).toMatchObject({
      baseUrl: "https://openrouter.ai/api/v1", apiMode: "chat_completions", keyRequired: true,
    });
    expect(presetDefaults("glm")).toMatchObject({
      baseUrl: "https://api.z.ai/api/paas/v4", apiMode: "chat_completions", keyRequired: true,
    });
    expect(presetDefaults("llama_cpp")).toMatchObject({
      baseUrl: "http://localhost:8080/v1", apiMode: "chat_completions", keyRequired: false, providerType: "local",
    });
    // Unknown ids fall back to the generic escape hatch.
    expect(presetDefaults("nonexistent").name).toBe("OpenAI-compatible");
    // The GLM Coding Plan preset targets the coding-plan endpoint — plan
    // keys have no pay-as-you-go balance, so `/api/paas/v4` answers them
    // with a permanent 1113 billing rejection.
    expect(presetDefaults("glm_coding_plan")).toMatchObject({
      baseUrl: "https://api.z.ai/api/coding/paas/v4", apiMode: "chat_completions", keyRequired: true, providerType: "cloud",
    });
    // OpenCode Zen targets the Go gateway — the curated subscription tier
    // agents are validated against; pay-as-you-go /zen/v1 shares the preset.
    expect(presetDefaults("opencode_zen")).toMatchObject({
      baseUrl: "https://opencode.ai/zen/go/v1", apiMode: "chat_completions", keyRequired: true, providerType: "cloud",
    });
  });

  it("infers the preset from each named provider's base URL", async () => {
    const { providerPreset } = await import("./providers.js");
    expect(providerPreset({ base_url: "https://api.deepseek.com/v1" })).toBe("deepseek");
    expect(providerPreset({ base_url: "https://openrouter.ai/api/v1" })).toBe("openrouter");
    expect(providerPreset({ base_url: "https://api.z.ai/api/paas/v4" })).toBe("glm");
    expect(providerPreset({ base_url: "https://api.z.ai/api/coding/paas/v4" })).toBe("glm_coding_plan");
    // Both Zen paths edit back into the OpenCode Zen preset — a connection
    // must not fall through to the generic escape hatch.
    expect(providerPreset({ base_url: "https://opencode.ai/zen/go/v1" })).toBe("opencode_zen");
    expect(providerPreset({ base_url: "https://opencode.ai/zen/v1" })).toBe("opencode_zen");
    expect(providerPreset({ base_url: "http://localhost:8080/v1" })).toBe("llama_cpp");
    expect(providerPreset({ base_url: "http://localhost:11434/v1" })).toBe("ollama");
    expect(providerPreset({ base_url: "https://api.openai.com/v1" })).toBe("openai");
    // The lm_studio fallback needs an explicit local classification — a bare
    // localhost URL is not enough (the pre-existing contract).
    expect(providerPreset({ base_url: "http://localhost:1234/v1", provider_type: "local" })).toBe("lm_studio");
  });

  it("does not infer, probe or silently reactivate a disabled transport", async () => {
    const { connectionModal, providerForm, saveProvider, saveConnection } = await import("./providers.js");
    const row = { id: "old", agent_id: "old", base_url: "https://api.openai.com/v1", api_mode: "disabled", model: "custom" };
    state.providerConfig = { providers: [row], connections: [row] };
    const form = parse(providerForm(row, true)).querySelector("form");
    expect(form.querySelector('[name="preset"]').value).toBe("disabled");
    await saveProvider(form, { ...row, preset: "disabled" });
    connectionModal("old");
    const connection = document.querySelector('[data-form="connection"]');
    expect(connection.querySelector('[name="preset"]').value).toBe("disabled");
    await saveConnection(connection, { ...row, connection_id: "old", preset: "disabled" });
    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("provider-config"))).toBe(false);
  });

  it("blocks saving a disabled transport and shows the blocking message as a toast", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const row = { id: "old", agent_id: "old", base_url: "https://api.openai.com/v1", api_mode: "disabled", model: "custom" };
    state.providerConfig = { providers: [row], connections: [] };
    state.toasts = [];
    const form = parse(providerForm(row, true)).querySelector("form");
    await saveProvider(form, { ...row, preset: "disabled" });
    expect(state.toasts.some((t) => t.message === "Select a supported provider before using this endpoint.")).toBe(true);
    expect(state.toasts.some((t) => t.type === "bad")).toBe(true);
    expect(invokeMock.mock.calls.some(([, options]) => options?.path?.includes("provider-config"))).toBe(false);
  });

  it("saves a valid payload when a supported transport is selected on a disabled connection", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const row = { id: "old", agent_id: "old", base_url: "https://api.openai.com/v1", api_mode: "disabled", model: "custom" };
    state.providerConfig = { providers: [row], connections: [row] };
    state.toasts = [];
    const form = parse(providerForm(row, true)).querySelector("form");
    await saveProvider(form, { ...row, agent_id: "old", base_url: "https://api.openai.com/v1", model: "custom", preset: "openai_responses", api_key: "", temperature: "0", timeout_seconds: "60", max_retries: "3", max_iterations: "15", max_history_window: "20", max_tool_output_chars: "2000", system_prompt_ids: [] });
    const call = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/old"));
    expect(call).toBeDefined();
    const body = JSON.parse(call[1].body);
    expect(body.api_mode).toBe("responses");
  });

  it("keeps custom compatible endpoints on the generic preset", async () => {
    const { providerPreset } = await import("./providers.js");
    expect(providerPreset({ base_url: "https://proxy.example.net/v1", api_mode: "chat_completions" })).toBe("openai_compatible");
  });

  it("writes api_mode from the preset on an inline provider save", async () => {
    const { saveProvider } = await import("./providers.js");
    const base = {
      agent_id: "resp", display_name: "Responses", api_key: "", model: "gpt-6.1-sol",
      role: "big", temperature: "0", timeout_seconds: "60", max_retries: "3",
      max_iterations: "15", max_history_window: "20", max_tool_output_chars: "2000",
      system_prompt_ids: [],
    };
    const form = parse((await import("./providers.js")).providerForm()).querySelector("form");
    await saveProvider(form, { ...base, base_url: "https://api.openai.com/v1", preset: "openai_responses" });
    const responses = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/resp"));
    expect(JSON.parse(responses[1].body).api_mode).toBe("responses");

    invokeMock.mockClear();
    invokeMock.mockResolvedValue("{}");
    await saveProvider(form, { ...base, agent_id: "ds", base_url: "https://api.deepseek.com/v1", preset: "deepseek" });
    const deepseek = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/ds"));
    expect(JSON.parse(deepseek[1].body).api_mode).toBe("chat_completions");
  });

  it("omits api_mode on a connection-backed profile save (the connection owns transport)", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    state.providerConfig = {
      providers: [],
      connections: [{ id: "openrouter", display_name: "OpenRouter", base_url: "https://openrouter.ai/api/v1" }],
    };
    const form = parse(providerForm({ connection: "openrouter", model: "glm-5.3" })).querySelector("form");
    await saveProvider(form, {
      agent_id: "routed", display_name: "Routed", base_url: "https://openrouter.ai/api/v1",
      api_key: "", model: "glm-5.3", connection: "openrouter", role: "big",
      preset: "openrouter", temperature: "0", timeout_seconds: "60", max_retries: "3",
      max_iterations: "15", max_history_window: "20", max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/routed"));
    expect("api_mode" in JSON.parse(request[1].body)).toBe(false);
  });

  it("a ChatGPT-plan profile save keeps its auth mode and its responses wire", async () => {
    // The dangerous edit is the silent one: a preset whose default wire is
    // chat_completions must never win on a subscription profile. The form's
    // preset IS the auth story, so re-saving an untouched plan profile
    // re-asserts the subscription mode — and the wire follows the preset.
    const { providerForm, saveProvider } = await import("./providers.js");
    state.providerConfig = {
      providers: [{ agent_id: "chatgpt_plan", auth_mode: "chatgpt_subscription", api_mode: "responses" }],
      connections: [],
    };
    const form = parse(providerForm({ agent_id: "chatgpt_plan", model: "gpt-6.1-sol", auth_mode: "chatgpt_subscription" })).querySelector("form");
    // Read the selected OPTION, not select.value: happy-dom's template parse
    // does not reflect the `selected` attribute onto select.value.
    expect(form.querySelector('[name="preset"] option[selected]').value).toBe("chatgpt_plan");
    expect(form.querySelector('[data-auth-scope="api_key"]').hidden).toBe(true);
    await saveProvider(form, {
      agent_id: "chatgpt_plan", display_name: "ChatGPT plan", base_url: "https://api.openai.com/v1",
      api_key: "", model: "gpt-6.1-sol", role: "big", preset: "chatgpt_plan",
      temperature: "1", timeout_seconds: "60", max_retries: "3",
      max_iterations: "15", max_history_window: "20", max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/chatgpt_plan"));
    const body = JSON.parse(request[1].body);
    expect(body.auth_mode).toBe("chatgpt_subscription");
    expect(body.api_mode).toBe("responses");
    expect(body.api_key).toBeNull();
  });

  it("a plain profile save asserts the api_key mode its preset carries", async () => {
    // The preset is the source of truth, so a form always names its mode —
    // "api_key" for every non-ChatGPT preset, identical in effect to the
    // gateway default; connection-backed forms still preserve whatever the
    // profile already is.
    const { providerForm, saveProvider } = await import("./providers.js");
    state.providerConfig = { providers: [], connections: [] };
    const form = parse(providerForm()).querySelector("form");
    await saveProvider(form, {
      agent_id: "ds", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1",
      api_key: "", model: "deepseek-pro", role: "big", preset: "deepseek",
      temperature: "0", timeout_seconds: "60", max_retries: "3",
      max_iterations: "15", max_history_window: "20", max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/ds"));
    expect(JSON.parse(request[1].body).auth_mode).toBe("api_key");
  });

  it("the provider list marks a ChatGPT-plan profile as plan-covered", async () => {
    const { providerListButton } = await import("./providers.js");
    const plan = providerListButton({
      agent_id: "chatgpt_plan", model: "gpt-6.1-sol", role: "big",
      auth_mode: "chatgpt_subscription",
    });
    expect(plan).toContain("is-plan");
    expect(plan).toContain("Plan");
    const plain = providerListButton({ agent_id: "ds", model: "deepseek-pro", role: "big" });
    expect(plain).not.toContain("is-plan");
  });

  it("defaults max_iterations high and admits values above the old 1000 ceiling", async () => {
    // A run that stops at a low cap costs the operator a manual "continue"
    // tap, which is the friction this default exists to remove. The default
    // and the ceiling are ONE decision: the submit guard reads this field and
    // rejects anything outside its range, so a raised default under the old
    // 1000 ceiling would be refused by the very guard that reads it.
    const { providerForm, saveProvider } = await import("./providers.js");
    const input = parse(providerForm()).querySelector('[name="max_iterations"]');
    expect(Number(input.getAttribute("value"))).toBe(1234);
    expect(Number(input.getAttribute("max"))).toBeGreaterThanOrEqual(1234);

    const base = (agent_id, max_iterations) => ({
      agent_id, display_name: agent_id, base_url: "https://api.example.com/v1",
      api_key: "", model: "m", role: "big", preset: "deepseek",
      temperature: "0", timeout_seconds: "60", max_retries: "3",
      max_iterations, max_history_window: "20", max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });

    // Saving the prefilled value is the path a new profile actually takes, and
    // it must land 1234 on the wire.
    invokeMock.mockClear();
    invokeMock.mockResolvedValue("{}");
    const form = parse(providerForm()).querySelector("form");
    await saveProvider(form, base("prefilled", "1234"));
    const prefilled = invokeMock.mock.calls
      .find(([, options]) => options?.path?.includes("/provider-config/providers/prefilled"));
    expect(JSON.parse(prefilled[1].body).max_iterations).toBe(1234);

    // A BLANK field saves the shipped default rather than the zero opt-out:
    // clearing the box to retype must never silently hand the operator an
    // uncapped run. "No turn limit" is what you TYPE (0), not what you leave.
    invokeMock.mockClear();
    state.toasts = [];
    await saveProvider(form, base("blank", ""));
    const blank = invokeMock.mock.calls
      .find(([, options]) => options?.path?.includes("/provider-config/providers/blank"));
    expect(JSON.parse(blank[1].body).max_iterations).toBe(1234);

    // …and an EXPLICIT 0 is the opt-out, carried to the wire as 0.
    invokeMock.mockClear();
    await saveProvider(form, base("unlimited", "0"));
    const unlimited = invokeMock.mock.calls
      .find(([, options]) => options?.path?.includes("/provider-config/providers/unlimited"));
    expect(JSON.parse(unlimited[1].body).max_iterations).toBe(0);
  });

  it("a new model defaults temperature to 1 — blank saves 1, explicit 0 stays 0", async () => {
    // The runtime's own profile default is 1.0 (vendor reasoning models ship
    // eval configs at 1.0; greedy decoding is a per-profile opt-in), so the
    // form prefill, the blank-save fallback, and the preset reset must all
    // carry the same 1 — a new model must never land on the wire at 0.
    const { providerForm, saveProvider, applyProviderPreset } = await import("./providers.js");

    const rendered = parse(providerForm());
    expect(rendered.querySelector('[name="temperature"]').getAttribute("value")).toBe("1");

    const base = (agent_id, temperature) => ({
      agent_id, display_name: agent_id, base_url: "https://api.example.com/v1",
      api_key: "", model: "m", role: "big", preset: "deepseek",
      temperature, timeout_seconds: "60", max_retries: "3",
      max_iterations: "1234", max_history_window: "20", max_tool_output_chars: "2000",
      system_prompt_ids: [],
    });
    state.toasts = [];
    const form = parse(providerForm()).querySelector("form");

    // A BLANK temperature saves the default (1), never greedy.
    invokeMock.mockClear();
    invokeMock.mockResolvedValue("{}");
    await saveProvider(form, base("blank-temp", ""));
    const blank = invokeMock.mock.calls
      .find(([, options]) => options?.path?.includes("/provider-config/providers/blank-temp"));
    expect(JSON.parse(blank[1].body).temperature).toBe(1);

    // …and an EXPLICIT 0 — the operator's greedy opt-in — still reaches the
    // wire as 0.
    invokeMock.mockClear();
    await saveProvider(form, base("greedy", "0"));
    const greedy = invokeMock.mock.calls
      .find(([, options]) => options?.path?.includes("/provider-config/providers/greedy"));
    expect(JSON.parse(greedy[1].body).temperature).toBe(0);

    // Picking a preset re-seeds the temperature field with the same default.
    const attached = parse(providerForm()).querySelector("form");
    document.body.appendChild(attached);
    try {
      applyProviderPreset("deepseek");
      expect(attached.querySelector('[name="temperature"]').value).toBe("1");
    } finally {
      attached.remove();
    }
  });

  it("the connection save carries provider_type and api_mode from the preset", async () => {
    const { saveConnection } = await import("./providers.js");
    state.toasts = [];
    invokeMock.mockClear();
    invokeMock.mockResolvedValue("{}");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value=""><input name="display_name" value="OpenRouter"><input name="base_url" value="https://openrouter.ai/api/v1"><input name="preset" value="openrouter"><input name="timeout_seconds" value="60"><button type="submit">Create</button>`;
    await saveConnection(form, {
      connection_id: "", display_name: "OpenRouter", base_url: "https://openrouter.ai/api/v1",
      preset: "openrouter", timeout_seconds: "60",
    });
    const call = invokeMock.mock.calls.find(([, options]) => (options?.path || "").includes("/provider-config/connections/openrouter"));
    expect(call).toBeDefined();
    const body = JSON.parse(call[1].body);
    expect(body.provider_type).toBe("cloud");
    expect(body.api_mode).toBe("chat_completions");
  });

  it("renders the full preset list in both forms with the generic option last", async () => {
    const { providerForm, connectionModal } = await import("./providers.js");
    const options = [...parse(providerForm()).querySelectorAll('[name="preset"] option')].map((option) => option.value);
    expect(options).toEqual([
      "lm_studio", "ollama", "llama_cpp", "openai", "openai_responses",
      "deepseek", "openrouter", "glm", "glm_coding_plan", "opencode_zen", "chatgpt_plan", "openai_compatible",
    ]);
    connectionModal();
    const connectionForm = document.querySelector('#modalContent [data-form="connection"]');
    const connectionOptions = [...connectionForm.querySelectorAll('[name="preset"] option')].map((option) => option.value);
    expect(connectionOptions).toEqual(options);
  });
});

describe("provider system-prompt editor", () => {
  beforeEach(() => {
    state.promptPresets = [
      { id: "default", name: "OxAgent (default)", description: "Default.", body: "You are OxAgent." },
      { id: "concise", name: "Concise", description: "Short.", body: "Be brief." },
      { id: "blank", name: "None / custom", description: "Clear.", body: "" },
    ];
    // Tests that append a form to the live DOM must reset between cases so the
    // global querySelectors in the render helpers don't find a stale form.
    document.body.innerHTML = "";
  });

  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("surfaces the multi-select system-prompt catalog outside Advanced settings", async () => {
    const { providerForm } = await import("./providers.js");
    const node = parse(providerForm());
    const form = node.querySelector("form");
    // The prompt editor is its own fieldset, not nested under <details>.
    const editor = form.querySelector("fieldset.prompt-editor");
    expect(editor).not.toBeNull();
    expect(form.querySelector("details.advanced-settings fieldset.prompt-editor")).toBeNull();
    expect(editor.querySelector('[name="system_prompt_ids"]')).not.toBeNull();
    expect(editor.querySelector('[name="system_prompt_ids"]').multiple).toBe(true);
    expect(editor.querySelector('[data-action="preview-prompt"]')).not.toBeNull();
  });

  it("folds the behavior knobs into the single collapsed Advanced settings section", async () => {
    const { providerForm } = await import("./providers.js");
    const node = parse(providerForm());
    const form = node.querySelector("form");
    // One collapsed <details> for the tuner knobs (temperature, tiny-model
    // mode, action policy) — the standalone Behavior section is gone;
    // everything lives in the generic Advanced settings block, inputs still
    // collected on submit. The per-run turn ceiling is deliberately NOT here
    // (it is a limit the operator picks, not a tuner to dig for) — pinned by
    // its own test below.
    expect(form.querySelector("details.behavior-section")).toBeNull();
    const advanced = form.querySelector("details.advanced-settings");
    expect(advanced).not.toBeNull();
    expect(advanced.hasAttribute("open")).toBe(false);
    expect(advanced.querySelector('[name="temperature"]')).not.toBeNull();
    expect(advanced.querySelector('[name="max_iterations"]')).toBeNull();
    expect(advanced.querySelector('[name="compact_mode"]')).not.toBeNull();
    expect(advanced.querySelector('[name="tool_use_policy"]')).not.toBeNull();
    expect(advanced.textContent).toContain("Tiny model mode");
  });

  it("keeps the per-run turn ceiling OUT of the collapsed drawer, in the operator's own words", async () => {
    // The run banner says "Reached the turn limit" (chat.js) — the form said
    // "Max iterations" for the same thing, behind a 12-input drawer the
    // operator must open precisely when a run stops. The ceiling is the one
    // limit the operator sets on purpose, so it is a field you pick, not a
    // knob you dig for.
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    expect(form.querySelector('details.advanced-settings [name="max_iterations"]')).toBeNull();
    const field = form.querySelector('[name="max_iterations"]');
    expect(field).not.toBeNull();
    const label = field.closest("label").textContent;
    expect(label).toContain("turn");
    expect(label).not.toContain("iteration");
    // …and the hint says what the limit DOES, which is the operator's actual
    // question when a run stops on it.
    expect(label).toMatch(/continue/i);
    // Zero is the opt-out, so the field must ACCEPT it and say so: a min of 1
    // would refuse the one value that means "no turn limit".
    expect(field.getAttribute("min")).toBe("0");
    expect(label).toMatch(/0 for no turn limit/i);
  });

  it("prefills the iteration ceiling at the shipped default, not a low value", async () => {
    // A profile created with no explicit turn cap inherits the agent default,
    // so this prefill IS the effective ceiling for every new profile, and a
    // low one costs the operator a manual "continue" tap. Asserted as a
    // magnitude rather than the literal, so a deliberate bump of the shipped
    // default stays a one-line change here instead of a surprise.
    const { providerForm } = await import("./providers.js");
    const node = parse(providerForm());
    const input = node.querySelector('form [name="max_iterations"]');
    expect(Number(input.value)).toBeGreaterThanOrEqual(1000);
  });

  it("marks all saved system-prompt IDs as selected", async () => {
    const { providerForm } = await import("./providers.js");
    const selectedIds = [...parse(providerForm({ system_prompt_ids: ["default", "concise"] }))
      .querySelectorAll('[name="system_prompt_ids"] option[selected]')]
      .map((option) => option.value);
    expect(selectedIds).toEqual(["default", "concise"]);
  });

  it("resets prompt selection to the state captured when the form opened", async () => {
    const { providerForm, resetSystemPromptSelection } = await import("./providers.js");
    const node = parse(providerForm());
    const form = node.querySelector("form");
    document.body.append(form);
    const select = form.querySelector('[name="system_prompt_ids"]');
    select.options[1].selected = true;
    resetSystemPromptSelection();
    expect([...select.selectedOptions].map((option) => option.value)).toEqual([]);
  });

  it("preserves captured system-prompt IDs when saving before the catalog loads", async () => {
    // Regression: on first open the prompt catalog fetches async, so the
    // system_prompt_ids <select> can render empty while FormData omits an
    // unselected multiselect — a fast save then silently discarded the
    // profile's configured prompt ids. The save must fall back to the IDs
    // captured in data-selected-ids when the catalog hasn't produced options.
    state.promptPresets = []; // catalog not loaded → select has no options
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ system_prompt_ids: ["default", "concise"] }));
    const form = node.querySelector("form");
    const select = form.querySelector('[name="system_prompt_ids"]');
    // The captured ids are on the select; no options rendered (empty catalog).
    expect(select.dataset.selectedIds).toBe("default,concise");
    expect(select.options).toHaveLength(0);

    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await saveProvider(form, {
      agent_id: "preserve-prompt-ids",
      display_name: "P",
      base_url: "http://localhost:1234/v1",
      api_key: "",
      model: "qwen-4b",
      role: "big",
      preset: "lm_studio",
      temperature: "0",
      timeout_seconds: "60",
      max_retries: "3",
      max_iterations: "15",
      max_history_window: "20",
      max_tool_output_chars: "2000",
      system_prompt_ids: undefined, // FormData omitted the empty multiselect
    });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/preserve-prompt-ids"));
    expect(request).toBeDefined();
    expect(JSON.parse(request[1].body).system_prompt_ids).toEqual(["default", "concise"]);
  });

  it("preview toggles open and calls the preview endpoint", async () => {
    const { providerForm, previewPromptForm } = await import("./providers.js");
    const node = parse(providerForm({ compact_mode: true, system_prompt_ids: ["concise"] }));
    const form = node.querySelector("form");
    document.body.append(form);
    invokeMock.mockResolvedValue(JSON.stringify({ mode: "compact", base_prompt: "BASE", custom_prompt: "Be brief.", combined: "BASE\n\nBe brief." }));

    await previewPromptForm();
    const panel = form.querySelector(".prompt-preview");
    expect(panel.hidden).toBe(false);
    expect(panel.querySelector(".prompt-preview-combined").textContent).toContain("BASE");
    // A second call collapses it.
    await previewPromptForm();
    expect(panel.hidden).toBe(true);
  });
});

describe("provider Tiny model mode", () => {
  it("defaults the provider form and local presets to off", async () => {
    const { presetDefaults, providerForm } = await import("./providers.js");
    expect(presetDefaults("lm_studio").compactMode).toBe(false);
    expect(presetDefaults("ollama").compactMode).toBe(false);
    const form = parse(providerForm()).querySelector("form");
    expect(form.querySelector('[name="compact_mode"]').checked).toBe(false);
    expect(form.textContent).toContain("Tiny model mode");
  });

  it("renders an inline Retry button when model discovery fails", async () => {
    // Regression: on failure the #modelsLabel was set to a plain-text error with
    // no retry affordance — the only path was re-clicking "Detect Models". The
    // label now carries an inline Retry button (data-action=discover-models).
    const { discoverModels } = await import("./providers.js");
    // Mount a minimal provider form so discoverModels finds its DOM hooks.
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="provider">
        <input name="base_url" value="http://localhost:1234/v1">
        <input name="api_key" value="">
        <input name="preset" value="lm_studio">
        <input name="model" value="">
      </form>
      <span id="modelsLabel"></span>
      <div id="modelSuggestions" hidden></div>`);
    invokeMock.mockRejectedValue(new Error("Failed to fetch"));
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.innerHTML).toContain("data-action=\"discover-models\"");
    expect(label.innerHTML).toContain("Retry");
    expect(label.textContent).toMatch(/cannot reach/i);
    // Cleanup the mounted form so it doesn't leak into other tests. Wrapped
    // defensively — happy-dom's removeChild can throw if morphdom reconciled
    // the node elsewhere during the test.
    for (const sel of ['form[data-form="provider"]', "#modelsLabel", "#modelSuggestions"]) {
      try { document.querySelector(sel)?.remove(); } catch { /* already gone */ }
    }
  });
});

describe("endpoint-first save", () => {
  // A NEW standalone provider with a typed key links (or creates) the shared
  // endpoint for its base_url: the key is stored once, on the endpoint, and
  // "Add model" is one click afterwards. Edits and keyless local profiles
  // keep their storage shape.
  const saveData = (over = {}) => ({
    agent_id: "",
    display_name: "DeepSeek Flash",
    base_url: "https://api.deepseek.com/v1",
    api_key: "",
    model: "deepseek-flash",
    role: "big",
    preset: "deepseek",
    temperature: "0",
    timeout_seconds: "60",
    max_retries: "3",
    max_iterations: "15",
    max_history_window: "20",
    max_tool_output_chars: "2000",
    system_prompt_ids: [],
    ...over,
  });
  const mountForm = () => {
    const node = parse(providerForm());
    return node.querySelector("form");
  };
  let providerForm, saveProvider;
  beforeEach(async () => {
    ({ providerForm, saveProvider } = await import("./providers.js"));
  });

  it("creates the shared endpoint first and links the profile to it", async () => {
    await saveProvider(mountForm(), saveData({ api_key: "sk-test" }));
    const connectionPut = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("/provider-config/connections/deepseek_flash"));
    expect(connectionPut).toBeDefined();
    const connectionBody = JSON.parse(connectionPut[1].body);
    expect(connectionBody.base_url).toBe("https://api.deepseek.com/v1");
    expect(connectionBody.api_key).toBe("sk-test");
    const providerPut = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("/provider-config/providers/deepseek_flash"));
    const body = JSON.parse(providerPut[1].body);
    expect(body.connection).toBe("deepseek_flash");
    // The key lives on the endpoint now — the profile keeps no inline copy.
    expect(body.api_key).toBeNull();
    expect(body.preserve_api_key).toBe(true);
    // The connection owns transport: no per-profile api_mode.
    expect(body.api_mode).toBeUndefined();
  });

  it("reuses an existing endpoint with the same base_url — no second key written", async () => {
    state.providerConfig = {
      providers: [],
      connections: [{ id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" }],
    };
    await saveProvider(mountForm(), saveData({ api_key: "sk-anything" }));
    expect(invokeMock.mock.calls.some(([, o]) => o?.path?.includes("/provider-config/connections/"))).toBe(false);
    const providerPut = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("/provider-config/providers/deepseek_flash"));
    expect(JSON.parse(providerPut[1].body).connection).toBe("deepseek");
  });

  it("leaves an EDIT with its inline shape — no surprise migration", async () => {
    state.providerConfig = {
      providers: [{ agent_id: "ds_flash", display_name: "DeepSeek Flash", base_url: "https://api.deepseek.com/v1", api_key_configured: true }],
      connections: [],
    };
    await saveProvider(mountForm(), saveData({ agent_id: "ds_flash", api_key: "sk-rotated" }));
    expect(invokeMock.mock.calls.some(([, o]) => o?.path?.includes("/provider-config/connections/"))).toBe(false);
    const providerPut = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("/provider-config/providers/ds_flash"));
    const body = JSON.parse(providerPut[1].body);
    expect(body.connection).toBe("");
    expect(body.api_key).toBe("sk-rotated");
  });

  it("keyless local profiles stay standalone", async () => {
    await saveProvider(mountForm(), saveData({ display_name: "Local LM", base_url: "http://localhost:1234/v1", preset: "lm_studio", model: "qwen-4b" }));
    expect(invokeMock.mock.calls.some(([, o]) => o?.path?.includes("/provider-config/connections/"))).toBe(false);
    const providerPut = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("/provider-config/providers/local_lm"));
    expect(JSON.parse(providerPut[1].body).connection).toBe("");
  });
});

describe("model auto-pick on discovery", () => {
  // Local presets keep the aggressive auto-pick (their catalog IS the running
  // model list). Cloud endpoints only auto-fill the unambiguous case —
  // exactly one discovered model over an empty field — so a multi-model
  // catalog never silently chooses for the operator.
  const mount = (preset, model = "") => {
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="provider">
        <input name="base_url" value="https://api.example.com/v1">
        <input name="api_key" value="">
        <input name="preset" value="${preset}">
        <input name="model" value="${model}">
      </form>
      <span id="modelsLabel"></span>
      <div id="modelSuggestions" hidden></div>`);
  };
  const unmount = () => {
    for (const sel of ['form[data-form="provider"]', "#modelsLabel", "#modelSuggestions"]) {
      try { document.querySelector(sel)?.remove(); } catch { /* already gone */ }
    }
  };

  it("a cloud endpoint exposing exactly one model fills the empty field", async () => {
    const { discoverModels } = await import("./providers.js");
    mount("openai_compatible");
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["only-model"] }) });
    await discoverModels(true);
    expect(document.querySelector('[name="model"]').value).toBe("only-model");
    unmount();
  });

  it("a multi-model cloud catalog never silently chooses — the field stays empty", async () => {
    const { discoverModels } = await import("./providers.js");
    mount("openai_compatible");
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["model-a", "model-b"] }) });
    await discoverModels(true);
    expect(document.querySelector('[name="model"]').value).toBe("");
    // The picker still carries the full catalog for the manual pick.
    const { openModelSuggestions } = await import("./providers.js");
    openModelSuggestions();
    expect(document.querySelectorAll("#modelSuggestions .model-suggestion").length).toBe(2);
    unmount();
  });

  it("local presets keep the aggressive auto-pick (first discovered wins)", async () => {
    const { discoverModels } = await import("./providers.js");
    mount("lm_studio");
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["qwen3-32b", "gpt-oss-20b"] }) });
    await discoverModels(true);
    expect(document.querySelector('[name="model"]').value).toBe("qwen3-32b");
    unmount();
  });
});

describe("discovery names the connection", () => {
  // The stored connection key never leaves the gateway, so the desktop
  // sends WHICH connection to probe with; the gateway resolves the stored
  // key server-side and the probe can verify.
  const unmount = () => {
    for (const sel of ['form[data-form="provider"]', 'form[data-form="connection"]',
      "#modelsLabel", "#modelSuggestions", "#connectionModelsLabel"]) {
      try { document.querySelector(sel)?.remove(); } catch { /* already gone */ }
    }
  };

  it("a connection-backed profile form passes the connection id", async () => {
    const { discoverModels } = await import("./providers.js");
    // Real connection-backed forms carry NO api_key field (the key lives on
    // the endpoint) — the mount mirrors that.
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="provider">
        <input name="base_url" value="https://api.deepseek.com/v1">
        <input name="preset" value="deepseek">
        <input name="connection" value="deepseek">
        <input name="model" value="">
      </form>
      <span id="modelsLabel"></span>
      <div id="modelSuggestions" hidden></div>`);
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["deepseek-chat"] }) });
    await discoverModels(true);
    const call = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("models/discover"));
    expect(JSON.parse(call[1].body).connection_id).toBe("deepseek");
    unmount();
  });

  it("the connection edit form passes its own id (blank key field keeps verifying)", async () => {
    const { discoverModels } = await import("./providers.js");
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="connection">
        <input name="base_url" value="https://api.deepseek.com/v1">
        <input name="api_key" value="">
        <input name="connection_id" value="deepseek">
      </form>
      <span id="connectionModelsLabel"></span>`);
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["deepseek-chat"] }) });
    await discoverModels(false, "connection");
    const call = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("models/discover"));
    expect(JSON.parse(call[1].body).connection_id).toBe("deepseek");
    unmount();
  });

  it("a standalone form sends no connection id", async () => {
    const { discoverModels } = await import("./providers.js");
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="provider">
        <input name="base_url" value="https://api.example.com/v1">
        <input name="api_key" value="sk-typed">
        <input name="preset" value="openai_compatible">
        <input name="model" value="">
      </form>
      <span id="modelsLabel"></span>
      <div id="modelSuggestions" hidden></div>`);
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["m"] }) });
    await discoverModels(true);
    const call = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("models/discover"));
    expect(JSON.parse(call[1].body).connection_id).toBeNull();
    expect(JSON.parse(call[1].body).api_key).toBe("sk-typed");
    unmount();
  });
});

describe("key-required presets refuse to probe keyless", () => {
  // Picking OpenAI used to fire a keyless probe instantly; the guaranteed
  // 401 read as "the provider rejected your key" on a form the user hadn't
  // pasted into yet. Now the form waits for the key (and auto-runs when it
  // lands), while connection edits keep probing via the stored key.
  const mount = (over = {}) => {
    const fields = { base_url: "https://api.openai.com/v1", api_key: "", preset: "openai", connection_id: "", ...over };
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="connection">
        <input name="base_url" value="${fields.base_url}">
        <input name="api_key" value="${fields.api_key}">
        <input name="preset" value="${fields.preset}">
        <input name="connection_id" value="${fields.connection_id}">
      </form>
      <span id="connectionModelsLabel"></span>`);
  };
  const unmount = () => {
    for (const sel of ['form[data-form="connection"]', "#connectionModelsLabel"]) {
      try { document.querySelector(sel)?.remove(); } catch { /* already gone */ }
    }
  };

  it("a key-required preset with an empty key field waits instead of probing", async () => {
    const { discoverModels } = await import("./providers.js");
    mount();
    await discoverModels(false, "connection");
    const label = document.querySelector("#connectionModelsLabel");
    expect(label.textContent).toContain("Paste your OpenAI API key");
    expect(invokeMock.mock.calls.some(([, o]) => o?.path?.includes("models/discover"))).toBe(false);
    unmount();
  });

  it("fires once the key lands", async () => {
    const { discoverModels } = await import("./providers.js");
    mount({ api_key: "sk-typed" });
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["gpt-4o"] }) });
    await discoverModels(false, "connection");
    // The awaited call completes before the assertion — the success line is
    // the proof the probe ran (the transient "Loading…" is already gone).
    expect(document.querySelector("#connectionModelsLabel").textContent).toBe("Reachable — key not verified. 1 model detected.");
    unmount();
  });

  it("a connection edit with a blank key still probes via the stored key", async () => {
    const { discoverModels } = await import("./providers.js");
    mount({ connection_id: "openai_main" });
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["gpt-4o"] }) });
    await discoverModels(false, "connection");
    const call = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("models/discover"));
    expect(JSON.parse(call[1].body).connection_id).toBe("openai_main");
    unmount();
  });

  it("the key input carries the auto-detect hook in both forms", async () => {
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm({ base_url: "https://api.openai.com/v1" })).querySelector("form");
    expect(form.querySelector('[name="api_key"]').dataset.input).toBe("provider-api-key");
  });
});

describe("model discovery rendering", () => {
  // The discovery endpoint now classifies provider-side failures (unreachable
  // endpoint, rejected key, timeout) and returns them as non-2xx responses
  // with a user-facing reason. The picker must render that reason verbatim —
  // never the old "Connected, but no models were returned" false positive,
  // which the audit showed for all three failure modes.
  const mountDiscoveryForm = () => {
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="provider">
        <input name="base_url" value="http://localhost:1234/v1">
        <input name="api_key" value="">
        <input name="preset" value="lm_studio">
        <input name="model" value="">
      </form>
      <span id="modelsLabel"></span>
      <div id="modelSuggestions" hidden></div>`);
  };
  const unmountDiscoveryForm = () => {
    for (const sel of ['form[data-form="provider"]', "#modelsLabel", "#modelSuggestions"]) {
      try { document.querySelector(sel)?.remove(); } catch { /* already gone */ }
    }
  };
  const gatewayResponse = (status, body) => ({ status, body: JSON.stringify(body) });

  it("renders a classified auth failure verbatim with Retry", async () => {
    const { discoverModels } = await import("./providers.js");
    mountDiscoveryForm();
    const reason = "the provider rejected the API key (HTTP 401) — check the API key on this profile or its connection";
    invokeMock.mockResolvedValue(gatewayResponse(502, { error: reason }));
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.textContent).toContain(reason);
    expect(label.innerHTML).toContain("data-action=\"discover-models\"");
    // The false "Connected" claim must never appear on a failure.
    expect(label.textContent).not.toContain("Connected, but no models");
    // A classified reason is not a gateway outage.
    expect(label.textContent).not.toMatch(/cannot reach/i);
    unmountDiscoveryForm();
  });

  it("renders a classified unreachable reason verbatim with Retry", async () => {
    const { discoverModels } = await import("./providers.js");
    mountDiscoveryForm();
    const reason = "could not reach http://127.0.0.1:59999 — check that the provider is running and the base URL is correct";
    invokeMock.mockResolvedValue(gatewayResponse(502, { error: reason }));
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.textContent).toContain(reason);
    expect(label.textContent).not.toContain("Connected, but no models");
    unmountDiscoveryForm();
  });

  it("renders Connected — API key verified only when key_verified is true", async () => {
    // F5: a public catalog (OpenRouter) answers 200 with any key, so the
    // success line may only claim the key works when the gateway's authed
    // key probe verified it.
    const { discoverModels } = await import("./providers.js");
    mountDiscoveryForm();
    invokeMock.mockResolvedValue(gatewayResponse(200, { models: ["model-a", "model-b"], key_verified: true }));
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.textContent).toContain("Connected — API key verified. 2 model(s) available: model-a, model-b");
    unmountDiscoveryForm();
  });

  it("never claims the key works when key_verified is false", async () => {
    const { discoverModels } = await import("./providers.js");
    mountDiscoveryForm();
    invokeMock.mockResolvedValue(gatewayResponse(200, { models: ["model-a"], key_verified: false }));
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.textContent).toContain("Endpoint reachable (API key not verified)");
    expect(label.textContent).not.toContain("Connected");
    unmountDiscoveryForm();
  });

  it("keeps the reachable-but-empty message for a genuine empty catalog", async () => {
    const { discoverModels } = await import("./providers.js");
    mountDiscoveryForm();
    invokeMock.mockResolvedValue(gatewayResponse(200, { models: [], key_verified: false }));
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.textContent).toContain("Endpoint reachable (API key not verified). No models were returned");
    unmountDiscoveryForm();
  });

  it("skips the request entirely on a pristine form with no base URL (F6)", async () => {
    const { discoverModels } = await import("./providers.js");
    mountDiscoveryForm();
    const form = document.querySelector('[data-form="provider"]');
    form.querySelector('[name="base_url"]').value = "";
    invokeMock.mockClear();
    await discoverModels();
    const label = document.querySelector("#modelsLabel");
    expect(label.textContent).toContain("Enter a base URL");
    // No discovery POST fired, and no stale Retry button was planted.
    expect(invokeMock.mock.calls.filter((c) => c[1]?.path?.includes("models/discover"))).toHaveLength(0);
    expect(label.innerHTML).not.toContain("Retry");
    unmountDiscoveryForm();
  });

  it("stores discovered context windows and prefills the form field", async () => {
    const { discoverModels, prefillContextWindow } = await import("./providers.js");
    // discoverModels reads the FIRST provider form in the DOM, and earlier
    // tests leak forms that happy-dom refuses to remove (stale parents). A
    // leaked pristine form (empty base_url) would short-circuit discovery
    // instead of POSTing — so insert this test's form at the FRONT of the
    // body, making it the one discoverModels reads regardless of the leaks.
    document.body.insertAdjacentHTML("afterbegin", `
      <form data-form="provider" id="window-prefill-form">
        <input name="base_url" value="http://localhost:1234/v1">
        <input name="api_key" value="">
        <input name="preset" value="openai_compatible">
        <input name="model" value="">
        <input name="context_window_tokens" value="">
      </form>
      <span id="modelsLabel"></span>
      <div id="modelSuggestions" hidden></div>`);
    // One entry carries provider-reported context metadata, one doesn't.
    invokeMock.mockResolvedValue(gatewayResponse(200, {
      models: [{ id: "deepseek-v4-flash", context_length: 1000000 }, { id: "bare-model" }],
    }));
    await discoverModels();
    expect(state.discoveredModels).toEqual(["deepseek-v4-flash", "bare-model"]);
    expect(state.discoveredContextWindows).toEqual({ "deepseek-v4-flash": 1000000 });

    const form = document.querySelector("#window-prefill-form");
    const windowInput = form.querySelector('[name="context_window_tokens"]');
    form.model.value = "deepseek-v4-flash";
    prefillContextWindow(form);
    expect(windowInput.value).toBe("1000000");

    // Switching to a model with no reported metadata keeps the last value
    // (read-only suggestion — the operator can edit or clear it).
    form.model.value = "bare-model";
    prefillContextWindow(form);
    expect(windowInput.value).toBe("1000000");
    // …and an operator-entered value is never overwritten.
    form.model.value = "deepseek-v4-flash";
    windowInput.value = "64000";
    prefillContextWindow(form);
    expect(windowInput.value).toBe("64000");
    for (const sel of ['#window-prefill-form', "#modelsLabel", "#modelSuggestions"]) {
      try { document.querySelector(sel)?.remove(); } catch { /* already gone */ }
    }
  });
});

describe("provider form guard rails (base URL + number bounds)", () => {
  beforeEach(() => {
    state.toasts = [];
    invokeMock.mockClear();
    invokeMock.mockResolvedValue("{}");
  });

  function providerGatewayCalls() {
    return invokeMock.mock.calls.filter(([, options]) => (options?.path || "").includes("/provider-config/providers/"));
  }

  const VALID_PROVIDER_DATA = {
    agent_id: "worker",
    display_name: "Worker",
    base_url: "http://localhost:1234/v1",
    api_key: "",
    model: "qwen-4b",
    role: "big",
    preset: "lm_studio",
    temperature: "0",
    timeout_seconds: "60",
    max_retries: "3",
    max_iterations: "15",
    max_history_window: "20",
    max_tool_output_chars: "2000",
    system_prompt_ids: [],
  };

  it("rejects a URL without an http(s) scheme before hitting the gateway", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    // "localhost:1234/v1" parses with scheme "localhost:" — not an endpoint host.
    await saveProvider(form, { ...VALID_PROVIDER_DATA, base_url: "localhost:1234/v1" });
    expect(providerGatewayCalls()).toHaveLength(0);
    expect(state.toasts.some((t) => t.message.includes("must start with http:// or https://"))).toBe(true);
  });

  it("rejects a completely invalid URL with a specific message", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    await saveProvider(form, { ...VALID_PROVIDER_DATA, base_url: "not a url" });
    expect(providerGatewayCalls()).toHaveLength(0);
    expect(state.toasts.some((t) => t.message.includes("not a valid URL"))).toBe(true);
  });

  it("rejects out-of-range count fields like max_retries=100", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    await saveProvider(form, { ...VALID_PROVIDER_DATA, max_retries: "100" });
    expect(providerGatewayCalls()).toHaveLength(0);
    expect(state.toasts.some((t) => t.message.includes("Max retries must be between 0 and 20"))).toBe(true);
  });

  it("rejects a negative timeout", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    await saveProvider(form, { ...VALID_PROVIDER_DATA, timeout_seconds: "-5" });
    expect(providerGatewayCalls()).toHaveLength(0);
    expect(state.toasts.some((t) => t.message.includes("Timeout seconds must be between 1 and 3600"))).toBe(true);
  });

  it("still saves when the endpoint and counts are in range", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    await saveProvider(form, VALID_PROVIDER_DATA);
    expect(providerGatewayCalls()).toHaveLength(1);
  });

  it("sends 3 for a blank retries field and rejects every other blank count", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    // Retries is the one guarded field a blank can legally reach: its min is 0,
    // so nothing rejects the empty input and the save-site fallback IS the
    // effective default. Pinned so the fallback is never read as belt-and-
    // suspenders and deleted along with the dead ones.
    await saveProvider(form, { ...VALID_PROVIDER_DATA, agent_id: "blank-retries", max_retries: "" });
    expect(JSON.parse(providerGatewayCalls().at(-1)[1].body).max_retries).toBe(3);

    // Every other count REJECTS blank, so its save-site fallback can never
    // fire — the operator gets a message naming the field, not a hidden value.
    // max_iterations is deliberately absent: a blank there is legal input and
    // resolves to the shipped default (pinned in the preset suite above).
    for (const field of ["timeout_seconds", "max_history_window", "max_tool_output_chars"]) {
      invokeMock.mockClear();
      state.toasts = [];
      await saveProvider(form, { ...VALID_PROVIDER_DATA, agent_id: `blank-${field}`, [field]: "" });
      expect(providerGatewayCalls()).toHaveLength(0);
      expect(state.toasts.some((t) => t.message.includes("must be between"))).toBe(true);
    }
  });

  it("carries a save-site fallback only where a blank field is legal", async () => {
    const { PROVIDER_NUMBER_BOUNDS } = await import("./providers.js");
    const source = readFileSync(join(process.cwd(), "src/render/providers.js"), "utf8");
    const saveBody = source.slice(
      source.indexOf("export async function saveProvider"),
      source.indexOf("export async function saveConnection"),
    );
    // Every save-site line that reads a count off `data`, classified by whether
    // it SUBSTITUTES for an empty value (`|| default`, or the blank-check
    // ternary). Both shapes decide the field's own default, so both must obey
    // the same rule — the original regex only recognised the `||` shape and
    // silently stopped counting a field the moment its shape changed.
    // Scoped to COUNT fields: the bounds table plus `temperature`, the one count
    // deliberately outside it. Non-count assignments share the `data.`-reading
    // shape but have no numeric bounds, so they are not this guard's subject.
    const COUNT_FIELDS = new Set([...Object.keys(PROVIDER_NUMBER_BOUNDS), "temperature"]);
    const counted = [...saveBody.matchAll(/^\s*(\w+): (.+data\.(\w+).*),$/gm)]
      .map(([, , expr, field]) => ({ field, defaulting: /\|\||\?\?/.test(expr) }))
      .filter((entry) => COUNT_FIELDS.has(entry.field));
    expect(counted.map((entry) => entry.field)).toEqual([
      "temperature", "timeout_seconds", "max_retries", "max_iterations",
      "max_history_window", "max_tool_output_chars", "context_window_tokens", "stream_output_char_cap",
      "turn_text_char_cap", "stream_stall_seconds",
    ]);

    // A default that can never fire is worse than none: the next reader takes
    // it for the effective default and edits the wrong number. The bounds table
    // is the rule — blank is legal input only where nothing rejects it (no
    // bounds, or a min of 0).
    const blankIsLegal = (field) => {
      const rule = PROVIDER_NUMBER_BOUNDS[field];
      return !rule || rule.optional || rule.min === 0;
    };
    expect(counted.filter((entry) => entry.defaulting && !blankIsLegal(entry.field)).map((entry) => entry.field))
      .toEqual([]);
    // …and the ones that may substitute do: temperature is unguarded, retries'
    // min is 0 and the ceiling's min is 0 (the "no turn limit" opt-out), and the
    // optional caps resolve blank to null by their own rule.
    expect(counted.filter((entry) => entry.defaulting).map((entry) => entry.field))
      .toEqual(["temperature", "max_retries", "max_iterations", "context_window_tokens", "stream_output_char_cap", "turn_text_char_cap", "stream_stall_seconds"]);
  });

  it("rejects a malformed connection base URL too", async () => {
    const { saveConnection } = await import("./providers.js");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value="bad"><input name="display_name" value="Bad"><input name="base_url" value="localhost:8080"><button type="submit">Create</button>`;
    await saveConnection(form, { connection_id: "bad", display_name: "Bad", base_url: "localhost:8080" });
    expect(invokeMock.mock.calls.some(([, options]) => (options?.path || "").includes("/provider-config/connections/"))).toBe(false);
    expect(state.toasts.some((t) => t.message.includes("must start with http:// or https://"))).toBe(true);
  });

  it("carries min/max bounds on the unbounded number inputs", async () => {
    const { providerForm } = await import("./providers.js");
    const form = parse(providerForm()).querySelector("form");
    const attr = (name) => {
      const input = form.querySelector(`[name="${name}"]`);
      return [input.getAttribute("min"), input.getAttribute("max")];
    };
    // min 0 on the ceiling because 0 is the "no turn limit" opt-out; the other
    // required counts keep min 1.
    expect(attr("max_iterations")).toEqual(["0", "10000"]);
    expect(attr("timeout_seconds")).toEqual(["1", "3600"]);
    expect(attr("max_retries")).toEqual(["0", "20"]);
    expect(attr("max_history_window")).toEqual(["1", "10000"]);
    expect(attr("max_tool_output_chars")).toEqual(["1", "1000000"]);
  });
});

describe("connectionMissingFieldMessage", () => {
  it("returns null when name and base URL are both present", async () => {
    const { connectionMissingFieldMessage } = await import("./providers.js");
    expect(connectionMissingFieldMessage({ display_name: "Local", base_url: "http://localhost:1234/v1" })).toBeNull();
  });

  it("names the name when only the name is whitespace", async () => {
    const { connectionMissingFieldMessage } = await import("./providers.js");
    expect(connectionMissingFieldMessage({ display_name: "   ", base_url: "http://localhost:1234/v1" })).toBe("Set a connection name.");
  });

  it("names the base URL when only the base URL is whitespace", async () => {
    const { connectionMissingFieldMessage } = await import("./providers.js");
    expect(connectionMissingFieldMessage({ display_name: "Local", base_url: "   " })).toBe("Set a connection base URL.");
  });

  it("names both when both are whitespace", async () => {
    const { connectionMissingFieldMessage } = await import("./providers.js");
    expect(connectionMissingFieldMessage({ display_name: "  ", base_url: "  " })).toBe("Set a connection name and base URL.");
  });

  it("an explicit connection_id counts as the name", async () => {
    const { connectionMissingFieldMessage } = await import("./providers.js");
    expect(connectionMissingFieldMessage({ connection_id: "local", display_name: "  ", base_url: "http://localhost:1234/v1" })).toBeNull();
  });

  it("saveConnection toasts the precise message instead of the blanket one", async () => {
    const { saveConnection } = await import("./providers.js");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value=""><input name="display_name" value="   "><input name="base_url" value="http://localhost:1234/v1"><button type="submit">Create</button>`;
    await saveConnection(form, { connection_id: "", display_name: "   ", base_url: "http://localhost:1234/v1" });
    expect(invokeMock.mock.calls.some(([, options]) => (options?.path || "").includes("/provider-config/connections/"))).toBe(false);
    expect(state.toasts.some((t) => t.message === "Set a connection name.")).toBe(true);
  });
});

describe("saveConnection — the full save path (regression: #345)", () => {
  // Regression: #336's refactor moved the id derivation into
  // connectionMissingFieldMessage and dropped the connectionId/displayName
  // locals from saveConnection — every valid save threw a raw
  // "connectionId is not defined" ReferenceError (surfaced as a toast) before
  // ever reaching the gateway. The guard tests only exercised the early
  // returns, so the happy path shipped broken.
  beforeEach(() => {
    state.toasts = [];
    invokeMock.mockClear();
    invokeMock.mockResolvedValue("{}");
  });

  function connectionGatewayCalls() {
    return invokeMock.mock.calls.filter(([, options]) => (options?.path || "").includes("/provider-config/connections/"));
  }

  it("saves a new connection against the slugified display name", async () => {
    const { saveConnection } = await import("./providers.js");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value=""><input name="display_name" value="Local Models"><input name="base_url" value="http://localhost:1234/v1"><button type="submit">Create</button>`;
    await saveConnection(form, { connection_id: "", display_name: "Local Models", base_url: "http://localhost:1234/v1" });
    const calls = connectionGatewayCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0][1].path).toContain("/provider-config/connections/local_models");
    expect(state.toasts.some((t) => t.message.includes("Connection saved"))).toBe(true);
  });

  it("saves an edit against the explicit connection id", async () => {
    const { saveConnection } = await import("./providers.js");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value="deepseek"><input name="display_name" value="DeepSeek"><input name="base_url" value="https://api.deepseek.com/v1"><button type="submit">Save</button>`;
    await saveConnection(form, { connection_id: "deepseek", display_name: "DeepSeek", base_url: "https://api.deepseek.com/v1" });
    const calls = connectionGatewayCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0][1].path).toContain("/provider-config/connections/deepseek");
  });

  it("the plan preset moves a connection onto the plan sign-in and pins the plan root", async () => {
    const { saveConnection } = await import("./providers.js");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value="stuck"><select name="preset"><option value="chatgpt_plan" selected>plan</option></select><input name="display_name" value="ChatGPT plan"><input name="base_url" value="https://opencode.ai/zen/go/v1"><input name="api_key" value="sk-accidental"><button type="submit">Save</button>`;
    await saveConnection(form, { connection_id: "stuck", display_name: "ChatGPT plan", base_url: "https://opencode.ai/zen/go/v1", api_key: "sk-accidental", preset: "chatgpt_plan" });
    const body = JSON.parse(connectionGatewayCalls()[0][1].body);
    // The preset decides the credential story: the plan save carries the
    // sign-in mode, no key (the server refuses a keyed subscription
    // connection), and the pinned plan root.
    expect(body.auth_mode).toBe("chatgpt_subscription");
    expect(body.api_key).toBeNull();
    expect(body.base_url).toBe("https://api.openai.com/v1");
    expect(body.api_mode).toBe("responses");
  });

  it("a key preset keeps a connection on key auth with an explicit mode", async () => {
    const { saveConnection } = await import("./providers.js");
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value="stuck"><select name="preset"><option value="opencode_zen" selected>zen</option></select><input name="display_name" value="OpenCode Zen"><input name="base_url" value="https://opencode.ai/zen/go/v1"><input name="api_key" value="sk-new"><button type="submit">Save</button>`;
    await saveConnection(form, { connection_id: "stuck", display_name: "OpenCode Zen", base_url: "https://opencode.ai/zen/go/v1", api_key: "sk-new", preset: "opencode_zen" });
    const body = JSON.parse(connectionGatewayCalls()[0][1].body);
    // The mode is sent EXPLICITLY both ways: an omitted mode means "keep the
    // row's current story" server-side, which is exactly how a subscription
    // row once got stuck with no UI path back to key auth.
    expect(body.auth_mode).toBe("api_key");
    expect(body.api_key).toBe("sk-new");
  });

  it("saves a new connection under a suffixed id when the slug collides", async () => {
    const { saveConnection } = await import("./providers.js");
    // The 2026-10-16 hijack: a fresh add named "OpenAI-compatible" minted the
    // id `openai_compatible`, which already existed (the operator's OpenCode
    // Zen endpoint), and the PUT overwrote it — endpoint, auth story, and the
    // stored key (preserve_api_key: false). A colliding add must suffix.
    state.providerConfig = {
      connections: [
        { id: "openai_compatible", display_name: "OpenCode Zen", base_url: "https://opencode.ai/zen/go/v1", auth_mode: "api_key" },
      ],
      providers: [],
    };
    const form = document.createElement("form");
    form.innerHTML = `<input name="connection_id" value=""><input name="display_name" value="OpenAI-compatible"><input name="base_url" value="https://api.openai.com/v1"><button type="submit">Create</button>`;
    await saveConnection(form, { connection_id: "", display_name: "OpenAI-compatible", base_url: "https://api.openai.com/v1" });
    const calls = connectionGatewayCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0][1].path.endsWith("/provider-config/connections/openai_compatible_2")).toBe(true);
    expect(state.toasts.some((t) => t.message.includes("already exists"))).toBe(true);
  });
});

describe("connection modal model-discovery row", () => {
  it("renders button and status as a flex row (never the provider form's input grid)", async () => {
    const { connectionModal } = await import("./providers.js");
    connectionModal();
    // Queried through the harness modal singleton: an earlier describe's
    // afterEach wipes the body skeleton, detaching #modalContent from the
    // document while the singleton reference stays live.
    const row = modal.querySelector("#modalContent .connection-models");
    expect(row).not.toBeNull();
    // The regression: the hint span lived inside .model-picker — a grid built
    // for an input + button — so the wrapped multi-line status text collided
    // with the Detect Models button.
    expect(row.className).not.toContain("model-picker");
    expect(row.querySelector('[data-action="discover-connection-models"]')).not.toBeNull();
    const label = row.querySelector("#connectionModelsLabel");
    expect(label).not.toBeNull();
    expect(label.classList.contains("discover-status")).toBe(true);
  });

  it("reports a condensed status line with an amber dot when the key is unverified", async () => {
    const { discoverModels } = await import("./providers.js");
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["glm-4.5", "glm-4.6"], key_verified: false }) });
    // discoverModels queries the live document, so mount a real connection
    // form (the modal singleton sits detached from the document here).
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="connection">
        <input name="base_url" value="https://api.openai.com/v1">
        <input name="api_key" value="k">
        <input name="preset" value="openai">
        <input name="connection_id" value="">
      </form>
      <span id="connectionModelsLabel" class="hint discover-status"></span>`);
    try {
      await discoverModels(false, "connection");
      const label = document.querySelector("#connectionModelsLabel");
      expect(label.textContent).toBe("Reachable — key not verified. 2 models detected.");
      expect(label.classList.contains("is-partial")).toBe(true);
      expect(label.classList.contains("is-ok")).toBe(false);
    } finally {
      document.querySelector('form[data-form="connection"]')?.remove();
      document.querySelector("#connectionModelsLabel")?.remove();
    }
  });

  it("reports a green verified status and marks failures red", async () => {
    const { discoverModels } = await import("./providers.js");
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="connection">
        <input name="base_url" value="https://api.openai.com/v1">
        <input name="api_key" value="k">
        <input name="preset" value="openai">
        <input name="connection_id" value="">
      </form>
      <span id="connectionModelsLabel" class="hint discover-status"></span>`);
    try {
      invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["m"], key_verified: true }) });
      await discoverModels(false, "connection");
      const label = document.querySelector("#connectionModelsLabel");
      expect(label.textContent).toBe("Connected — key verified. 1 model detected.");
      expect(label.classList.contains("is-ok")).toBe(true);
      // A failure flips the dot to red and carries the retry affordance.
      invokeMock.mockRejectedValue(new Error("boom"));
      await discoverModels(false, "connection");
      expect(label.classList.contains("is-bad")).toBe(true);
      expect(label.querySelector('[data-action="discover-connection-models"]')).not.toBeNull();
    } finally {
      document.querySelector('form[data-form="connection"]')?.remove();
      document.querySelector("#connectionModelsLabel")?.remove();
    }
  });
});

describe("sign in with ChatGPT (auth follows the provider type — no picker)", () => {
  it("renders the scopes from the preset — key default, plan scope for the ChatGPT preset", async () => {
    const { providerForm } = await import("./providers.js");
    const plain = parse(providerForm({ agent_id: "w", model: "m" }));
    expect(plain.querySelector('[name="auth_mode_picker"]')).toBeNull();
    expect(plain.querySelector('[data-auth-scope="api_key"]').hidden).toBe(false);
    expect(plain.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(true);

    const plan = parse(providerForm({ agent_id: "w", model: "m", auth_mode: "chatgpt_subscription" }));
    expect(plan.querySelector('[name="preset"] option[selected]').value).toBe("chatgpt_plan");
    expect(plan.querySelector('[data-auth-scope="api_key"]').hidden).toBe(true);
    expect(plan.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(false);
    expect(plan.querySelector('[data-action="connect-chatgpt"]')).not.toBeNull();
    // Connection-backed profiles keep the connection-owned credential story
    // and carry no auth scopes of their own.
    expect(providerForm({ agent_id: "w", model: "m", connection: "c1" })).not.toContain("data-auth-scope");
  });

  it("saves the preset's auth mode — plan pins responses and carries no key", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const baseSave = {
      agent_id: "worker", display_name: "W", base_url: "http://127.0.0.1:9/v1",
      api_key: "", model: "gpt-6.1-sol", preset: "openai_compatible", temperature: "0",
      timeout_seconds: "60", max_retries: "3", max_iterations: "15",
      max_history_window: "20", max_tool_output_chars: "2000", system_prompt_ids: [],
    };
    const node = parse(providerForm({ agent_id: "worker", model: "gpt-6.1-sol" }));
    const form = node.querySelector("form");

    await saveProvider(form, { ...baseSave, preset: "chatgpt_plan" });
    const request = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"));
    const body = JSON.parse(request[1].body);
    expect(body.auth_mode).toBe("chatgpt_subscription");
    // The subscription route is responses-only: the wire flips in the same
    // save, and no key rides along.
    expect(body.api_mode).toBe("responses");
    expect(body.api_key).toBeNull();
    expect(body.preserve_api_key).toBe(true);

    invokeMock.mock.calls.length = 0;
    await saveProvider(form, { ...baseSave });
    const back = JSON.parse(invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/worker"))[1].body);
    expect(back.auth_mode).toBe("api_key");
  });

  it("applyProviderPreset swaps the scopes and keeps the key honest", async () => {
    const { providerForm, applyProviderPreset } = await import("./providers.js");
    document.body.insertAdjacentHTML("beforeend", providerForm({ agent_id: "w", model: "m" }));
    try {
      const form = document.querySelector('form[data-form="provider"]');

      form.querySelector('[name="preset"]').value = "chatgpt_plan";
      applyProviderPreset("chatgpt_plan");
      expect(form.querySelector('[data-auth-scope="api_key"]').hidden).toBe(true);
      expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(false);
      expect(form.querySelector('[data-auth-scope="api_key"] [name="api_key"]').required).toBe(false);

      form.querySelector('[name="preset"]').value = "openai";
      applyProviderPreset("openai");
      expect(form.querySelector('[data-auth-scope="api_key"]').hidden).toBe(false);
      expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(true);
    } finally {
      document.querySelector('form[data-form="provider"]')?.remove();
      document.querySelector("#modelsLabel")?.remove();
      document.querySelector("#modelSuggestions")?.remove();
    }
  });

  it("connect opens the browser at the authorize URL and says so", async () => {
    const { providerForm, connectChatGpt } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "w", model: "m", auth_mode: "chatgpt_subscription" }));
    const form = node.querySelector("form");
    invokeMock.mockReset();
    invokeMock.mockResolvedValue("{}");
    invokeMock.mockResolvedValueOnce(JSON.stringify({
      authorize_url: "https://auth.openai.com/oauth/authorize?client_id=x",
      redirect_uri: "http://127.0.0.1:57571/auth/callback",
      wait_seconds: 300,
    }));

    await connectChatGpt(form);
    const browserCall = invokeMock.mock.calls.find(([command]) => command === "open_in_browser");
    expect(browserCall).not.toBeNull();
    expect(browserCall[1].url).toBe("https://auth.openai.com/oauth/authorize?client_id=x");
    expect(form.querySelector("#chatgptAuthStatus").textContent).toContain("Browser opened");
  });

  it("plan-auth detection skips the key guard and names the auth mode", async () => {
    const { providerForm, discoverModels } = await import("./providers.js");
    // Auth now reads the form's preset select, and earlier tests leave stale
    // mounted provider forms behind — clear them so THIS form is the one
    // discoverModels finds.
    for (const stale of document.querySelectorAll('form[data-form="provider"]')) stale.remove();
    document.body.insertAdjacentHTML(
      "beforeend",
      providerForm({ agent_id: "w", model: "m", auth_mode: "chatgpt_subscription" }),
    );
    // happy-dom mis-resolves select.value from the `selected` attribute (the
    // real WebKit form is correct) — set it the way the browser would have.
    document.querySelector('form[data-form="provider"] [name="preset"]').value = "chatgpt_plan";
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ models: ["gpt-6.1-sol"], key_verified: true }) });
    await discoverModels(true);
    const call = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("models/discover"));
    expect(call).not.toBeNull();
    const body = JSON.parse(call[1].body);
    expect(body.auth_mode).toBe("chatgpt_subscription");
    expect(body.api_key).toBeNull();
    // The picker fills from the plan catalog instead of demanding a key.
    expect(document.querySelector("#modelsLabel").textContent).not.toContain("Paste your");
    for (const sel of ['form[data-form="provider"]', "#modelsLabel", "#modelSuggestions"]) {
      document.querySelector(sel)?.remove();
    }
  });

  it("the plan preset edits back from a subscription profile and carries the plan story", async () => {
    const { providerPreset, presetDefaults } = await import("./providers.js");
    // auth_mode outranks URL inference: the plan profile sits on
    // api.openai.com, which must not read back as the metered "openai" preset.
    expect(providerPreset({ auth_mode: "chatgpt_subscription", base_url: "https://api.openai.com/v1" })).toBe("chatgpt_plan");
    expect(providerPreset({ base_url: "https://api.openai.com/v1" })).toBe("openai");
    const defaults = presetDefaults("chatgpt_plan");
    expect(defaults.authMode).toBe("chatgpt_subscription");
    expect(defaults.apiMode).toBe("responses");
    expect(defaults.keyRequired).toBe(false);
  });

  it("a plan connection renders the sign-in row instead of endpoint+key, and saves without a key", async () => {
    const { applyProviderPreset, saveConnection } = await import("./providers.js");
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="connection">
        <input name="connection_id" value="">
        <select name="preset" data-form-type="connection"><option value="chatgpt_plan">ChatGPT subscription (sign-in)</option></select>
        <input name="display_name" value="">
        <div data-auth-scope="endpoint_key"><input name="base_url" value="https://api.openai.com/v1"><input name="api_key" value=""></div>
        <div data-auth-scope="chatgpt_subscription" hidden><button type="button" data-action="connect-chatgpt">Connect ChatGPT…</button><span id="chatgptAuthStatusConnection"></span></div>
      </form>`);
    const form = document.querySelector('form[data-form="connection"]');
    // Flipping the preset hides the endpoint+key block and shows the sign-in row.
    applyProviderPreset("chatgpt_plan", "connection");
    expect(form.querySelector('[data-auth-scope="endpoint_key"]').hidden).toBe(true);
    expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(false);
    expect(form.querySelector('[data-action="connect-chatgpt"]')).not.toBeNull();
    // The save sends the plan story and no key — the connection IS the credential.
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await saveConnection(form, {
      connection_id: "c1", preset: "chatgpt_plan", display_name: "ChatGPT (plan)",
      base_url: "https://api.openai.com/v1", api_key: "",
    });
    const call = invokeMock.mock.calls.find(([, o]) => o?.path?.includes("connections/c1"));
    expect(call).not.toBeNull();
    const body = JSON.parse(call[1].body);
    expect(body.auth_mode).toBe("chatgpt_subscription");
    expect(body.api_mode).toBe("responses");
    expect(body.api_key).toBeNull();
    form.remove();
  });

  it("offers Sign out only while a ChatGPT credential is stored", async () => {
    const { providerForm, refreshChatGptAuthStatus } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "w", model: "m", auth_mode: "chatgpt_subscription" }));
    const form = node.querySelector("form");
    const signOut = form.querySelector('[data-action="signout-chatgpt"]');
    expect(signOut).not.toBeNull();
    expect(signOut.hidden).toBe(true);

    invokeMock.mockReset();
    invokeMock.mockResolvedValueOnce({
      status: 200,
      body: JSON.stringify({ signed_in: true, pending: false, account: { email: "a@b.c", plan_scope: true } }),
    });
    await refreshChatGptAuthStatus(form);
    expect(signOut.hidden).toBe(false);

    invokeMock.mockResolvedValueOnce({ status: 200, body: JSON.stringify({ signed_in: false, pending: false }) });
    await refreshChatGptAuthStatus(form);
    expect(signOut.hidden).toBe(true);
  });

  it("sign out clears tokens but preserves verified registration", async () => {
    const { providerForm, signOutChatGpt } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "w", model: "m", auth_mode: "chatgpt_subscription" }));
    const form = node.querySelector("form");
    const signOut = form.querySelector('[data-action="signout-chatgpt"]');
    const connect = form.querySelector('[data-action="connect-chatgpt"]');
    signOut.hidden = false;
    connect.textContent = "Connected ✓ — Reconnect";

    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: JSON.stringify({ removed: true }) });
    expect(form.textContent).toContain("keeps the verified registration");
    await signOutChatGpt(form);

    const call = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/chatgpt/auth/logout"));
    expect(call).not.toBeNull();
    expect(call[1].method).toBe("POST");
    expect(signOut.hidden).toBe(true);
    expect(connect.textContent).toBe("Connect ChatGPT…");
    expect(form.querySelector("#chatgptAuthStatus").textContent).toContain("Signed out");
  });

  it("a failed sign out keeps the control and names the failure", async () => {
    const { providerForm, signOutChatGpt } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "w", model: "m", auth_mode: "chatgpt_subscription" }));
    const form = node.querySelector("form");
    const signOut = form.querySelector('[data-action="signout-chatgpt"]');
    signOut.hidden = false;

    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 500, body: "driver is locked" });
    await signOutChatGpt(form);

    expect(signOut.hidden).toBe(false);
    const statusEl = form.querySelector("#chatgptAuthStatus");
    expect(statusEl.textContent).toContain("Couldn't sign out");
    expect(statusEl.classList.contains("is-error")).toBe(true);
  });
});

describe("OpenAI Responses preset (key auth on the Responses wire)", () => {
  it("presetDefaults and the read-back agree on the wire and the credential story", async () => {
    const { presetDefaults, providerPreset } = await import("./providers.js");
    const defaults = presetDefaults("openai_responses");
    expect(defaults.apiMode).toBe("responses");
    expect(defaults.authMode).toBe("api_key");
    expect(defaults.keyRequired).toBe(true);
    expect(defaults.baseUrl).toBe("https://api.openai.com/v1");
    // The plan sign-in still wins its own read-back; a keyed Responses profile
    // must not fall through to the chat_completions "openai" preset, whose save
    // would silently rewrite the wire.
    expect(providerPreset({ auth_mode: "chatgpt_subscription", api_mode: "responses" })).toBe("chatgpt_plan");
    expect(providerPreset({ auth_mode: "api_key", api_mode: "responses", base_url: "https://api.openai.com/v1" })).toBe("openai_responses");
    expect(providerPreset({ auth_mode: "api_key", api_mode: "chat_completions", base_url: "https://api.openai.com/v1" })).toBe("openai");
  });

  it("renders the key scope, not the plan sign-in, and saves the Responses wire", async () => {
    const { providerForm, saveProvider } = await import("./providers.js");
    const node = parse(providerForm({ agent_id: "solver", model: "gpt-6.2-sol", api_mode: "responses" }));
    const form = node.querySelector("form");
    expect(form.querySelector('[name="preset"] option[selected]').value).toBe("openai_responses");
    expect(form.querySelector('[data-auth-scope="api_key"]').hidden).toBe(false);
    expect(form.querySelector('[data-auth-scope="chatgpt_subscription"]').hidden).toBe(true);

    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await saveProvider(form, {
      agent_id: "solver", display_name: "gpt-6.2-sol", base_url: "https://api.openai.com/v1",
      api_key: "", model: "gpt-6.2-sol", preset: "openai_responses", temperature: "0",
      timeout_seconds: "60", max_retries: "3", max_iterations: "15",
      max_history_window: "20", max_tool_output_chars: "2000", system_prompt_ids: [],
    });
    const call = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/providers/solver"));
    expect(call).not.toBeNull();
    const body = JSON.parse(call[1].body);
    expect(body.api_mode).toBe("responses");
    expect(body.auth_mode).toBe("api_key");
    expect(body.base_url).toBe("https://api.openai.com/v1");
  });

  it("a connection on the preset persists the Responses wire with a key", async () => {
    const { saveConnection } = await import("./providers.js");
    document.body.insertAdjacentHTML("beforeend", `
      <form data-form="connection">
        <input name="connection_id" value="">
        <select name="preset" data-form-type="connection"><option value="openai_responses" selected>OpenAI (Responses API)</option></select>
        <input name="display_name" value="OpenAI Responses">
        <input name="base_url" value="https://api.openai.com/v1">
        <input name="api_key" value="sk-test">
      </form>`);
    const form = document.querySelector('form[data-form="connection"]');
    invokeMock.mockReset();
    invokeMock.mockResolvedValue({ status: 200, body: "{}" });
    await saveConnection(form, {
      connection_id: "", preset: "openai_responses", display_name: "OpenAI Responses",
      base_url: "https://api.openai.com/v1", api_key: "sk-test",
    });
    const call = invokeMock.mock.calls.find(([, options]) => options?.path?.includes("/provider-config/connections/"));
    expect(call).not.toBeNull();
    const body = JSON.parse(call[1].body);
    expect(body.api_mode).toBe("responses");
    expect(body.auth_mode).toBe("api_key");
    expect(body.api_key).toBe("sk-test");
    form.remove();
  });
});

describe("connection-level archive control", () => {
  // The wholesale control reads the rows, not a connection latch (profiles
  // are the offered units): any live profile offers "Archive all", a fully
  // archived group offers "Restore".
  it("offers Archive all on a live group and Restore on a fully archived one", async () => {
    const { providerModal } = await import("./providers.js");
    state.providerConfig = {
      providers: [
        { agent_id: "beam", display_name: "beam-free", connection: "zen", role: "small" },
        { agent_id: "deep", display_name: "deepseek", connection: "zen", role: "big", archived: true },
      ],
      connections: [
        { id: "zen", display_name: "OpenCode Zen", base_url: "https://opencode.ai/zen/go/v1", auth_mode: "api_key" },
      ],
    };
    providerModal();
    const liveButton = modal.querySelector('#modalContent [data-action="archive-connection"][data-connection="zen"]');
    expect(liveButton).not.toBeNull();
    expect(liveButton.dataset.archived).toBe("1");
    expect(liveButton.textContent).toBe("Archive all");

    state.providerConfig.providers = state.providerConfig.providers.map((provider) => ({
      ...provider,
      archived: true,
    }));
    providerModal();
    const restoreButton = modal.querySelector('#modalContent [data-action="archive-connection"][data-connection="zen"]');
    expect(restoreButton).not.toBeNull();
    expect(restoreButton.dataset.archived).toBe("0");
    expect(restoreButton.textContent).toBe("Restore");
  });

  it("offers no archive control on a connection with no model profiles", async () => {
    const { providerModal } = await import("./providers.js");
    state.providerConfig = {
      providers: [],
      connections: [{ id: "empty", display_name: "Empty", base_url: "http://x/v1", auth_mode: "api_key" }],
    };
    providerModal();
    expect(modal.querySelector('#modalContent [data-action="archive-connection"]')).toBeNull();
    expect(modal.querySelector("#modalContent").textContent).toContain("No model profiles yet.");
  });
});
