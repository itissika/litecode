import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  CatalogModelDto,
  CatalogProviderDto,
  LlmSettings,
} from "../../../api/settings";
import { useSettingsStore } from "../../../stores/settingsStore";
import { useTurnStore } from "../../../stores/turnStore";
import { ProvidersSection } from "./ProvidersSection";
import {
  partitionProviders,
  providerBillingGroup,
} from "./providerBilling";

vi.mock("../../../api/settings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../api/settings")>();
  return {
    ...actual,
    getLlmSettings: vi.fn(),
    putProviderKey: vi.fn(),
    deleteProviderKey: vi.fn(),
    postCustomProvider: vi.fn(),
    putCustomProvider: vi.fn(),
    deleteCustomProvider: vi.fn(),
  };
});

import {
  deleteCustomProvider,
  deleteProviderKey,
  getLlmSettings,
  postCustomProvider,
  putCustomProvider,
  putProviderKey,
} from "../../../api/settings";

const mockedLlm = vi.mocked(getLlmSettings);
const mockedPut = vi.mocked(putProviderKey);
const mockedDelete = vi.mocked(deleteProviderKey);
const mockedPostCustom = vi.mocked(postCustomProvider);
const mockedPutCustom = vi.mocked(putCustomProvider);
const mockedDeleteCustom = vi.mocked(deleteCustomProvider);

function catalogModel(patch: Partial<CatalogModelDto> = {}): CatalogModelDto {
  return {
    ref: "opencode-go/deepseek-v4-flash",
    id: "deepseek-v4-flash",
    label: "DeepSeek V4 Flash",
    provider_id: "opencode-go",
    provider_name: "OpenCode Go",
    context_window: 200_000,
    context_window_max: 400_000,
    modalities: ["text", "image"],
    tool_call: true,
    json_output: false,
    enabled: true,
    ...patch,
  };
}

const commandCodeModel = catalogModel({
  ref: "commandcode/deepseek/deepseek-v4-flash",
  id: "deepseek/deepseek-v4-flash",
  provider_id: "commandcode",
  provider_name: "Command Code Goat",
});

function provider(patch: Partial<CatalogProviderDto> = {}): CatalogProviderDto {
  return {
    id: "opencode-go",
    name: "OpenCode Go",
    source: "seed",
    visible: true,
    configured: false,
    masked_api_key: null,
    endpoint: "https://opencode.example/v1",
    endpoint_type: "responses",
    models: [catalogModel()],
    ...patch,
  };
}

const commandCodeProvider = provider({
  id: "commandcode",
  name: "Command Code Goat",
  configured: true,
  masked_api_key: "sk-***cc",
  endpoint_type: "chat_completions",
  models: [commandCodeModel],
});

const arkProvider = provider({
  id: "ark-coding",
  name: "Ark Coding",
  models: [],
});
const hiddenProvider = provider({
  id: "hidden-one",
  name: "Hidden One",
  source: "seed",
  visible: false,
  models: [],
});

const baseProviders: CatalogProviderDto[] = [
  provider(),
  commandCodeProvider,
  arkProvider,
  hiddenProvider,
];

/** The wireframe card that owns a provider's key field — its data-configured
 *  attribute is the page's only status readout (no badge). */
function cardFor(providerName: string): HTMLElement {
  const card = screen
    .getByLabelText(`API key for ${providerName}`)
    .closest(".settings-provider-card");
  if (!card) throw new Error(`no provider card for ${providerName}`);
  return card as HTMLElement;
}

function llmDoc(patch: Partial<LlmSettings> = {}): LlmSettings {
  return {
    catalog_path: "C:\\Users\\x\\provider-catalog.toml",
    custom_catalog: { path: "C:\\x\\custom-providers.toml", error: null },
    revision: 3,
    providers: baseProviders,
    active_models: [commandCodeModel],
    ...patch,
  };
}

function withoutKey(id: string): CatalogProviderDto[] {
  return baseProviders.map((p) =>
    p.id === id ? { ...p, configured: false, masked_api_key: null } : p,
  );
}

function removeButton(providerName: string): HTMLButtonElement {
  return screen.getByRole("button", {
    name: `Clear API key for ${providerName}`,
  }) as HTMLButtonElement;
}

describe("ProvidersSection", () => {
  beforeEach(() => {
    mockedLlm.mockReset().mockResolvedValue(llmDoc());
    mockedPut.mockReset().mockResolvedValue({ revision: 4, docs: ["llm"] });
    mockedDelete.mockReset().mockResolvedValue({ revision: 5, docs: ["llm"] });
    useSettingsStore.setState({
      open: true,
      section: "connection",
      revision: 3,
      llm: llmDoc(),
      persistByDoc: {},
      docClock: {},
      loadError: null,
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("lists every visible provider up front, with add only for custom endpoints", () => {
    render(<ProvidersSection />);

    // Seed providers are fixed; the only add control is the custom group's.
    expect(screen.queryByRole("button", { name: "Add provider" })).toBeNull();
    expect(
      screen
        .getByTestId("providers-group-custom")
        .querySelector("button")
        ?.textContent,
    ).toContain("Add custom endpoint");

    expect(screen.getByLabelText("API key for OpenCode Go")).toBeTruthy();
    expect(screen.getByLabelText("API key for Command Code Goat")).toBeTruthy();
    expect(screen.getByLabelText("API key for Ark Coding")).toBeTruthy();
    // visible=false stays out of the page entirely.
    expect(screen.queryByLabelText("API key for Hidden One")).toBeNull();

    // Status is carried by the card itself, not by a badge.
    expect(cardFor("Ark Coding").getAttribute("data-configured")).toBe("false");

    // An empty field says the key is empty, and the catalog file — the
    // backend's own config — is never surfaced.
    const arkField = screen.getByLabelText(
      "API key for Ark Coding",
    ) as HTMLInputElement;
    expect(arkField.placeholder).toBe("Empty key");
    expect(screen.queryByText(/provider-catalog\.toml/)).toBeNull();
  });

  it("shows stored credentials as a masked echo, never as a value", () => {
    render(<ProvidersSection />);

    const field = screen.getByLabelText(
      "API key for Command Code Goat",
    ) as HTMLInputElement;
    expect(field.value).toBe("");
    expect(field.placeholder).toBe("Current: sk-***cc");
    expect(cardFor("Command Code Goat").getAttribute("data-configured")).toBe(
      "true",
    );
  });

  it("offers clear-key only on cards that hold a stored key, inside the field", () => {
    render(<ProvidersSection />);
    const clear = removeButton("Command Code Goat");
    expect(clear.parentElement?.querySelector("input")).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: "Clear API key for Ark Coding" }),
    ).toBeNull();
    // Seed providers can never be deleted.
    expect(screen.queryByRole("button", { name: /^Delete provider/ })).toBeNull();
  });

  it("removes a stored key through the key API and empties the card", async () => {
    mockedLlm.mockResolvedValue(
      llmDoc({ revision: 5, providers: withoutKey("commandcode") }),
    );
    render(<ProvidersSection />);

    fireEvent.click(removeButton("Command Code Goat"));

    await waitFor(() =>
      expect(cardFor("Command Code Goat").getAttribute("data-configured")).toBe(
        "false",
      ),
    );
    expect(mockedDelete).toHaveBeenCalledTimes(1);
    expect(mockedDelete).toHaveBeenCalledWith("commandcode");
    expect(mockedPut).not.toHaveBeenCalled();
    expect(
      (screen.getByLabelText("API key for Command Code Goat") as HTMLInputElement)
        .placeholder,
    ).toBe("Empty key");
    expect(
      screen.queryByRole("button", {
        name: "Clear API key for Command Code Goat",
      }),
    ).toBeNull();
  });

  it("saves the same key again after it was removed", async () => {
    vi.useFakeTimers();
    render(<ProvidersSection />);

    fireEvent.change(screen.getByLabelText("API key for Command Code Goat"), {
      target: { value: "sk-replaced" },
    });
    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedPut).toHaveBeenCalledTimes(1);

    mockedLlm.mockResolvedValue(
      llmDoc({ revision: 5, providers: withoutKey("commandcode") }),
    );
    fireEvent.click(removeButton("Command Code Goat"));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedDelete).toHaveBeenCalledWith("commandcode");

    fireEvent.change(screen.getByLabelText("API key for Command Code Goat"), {
      target: { value: "sk-replaced" },
    });
    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedPut).toHaveBeenCalledTimes(2);
    expect(mockedPut).toHaveBeenLastCalledWith("commandcode", "sk-replaced");
  });

  it("does not resurrect a removed key on a later save of another card", async () => {
    vi.useFakeTimers();
    render(<ProvidersSection />);
    const commandCodeField = () =>
      screen.getByLabelText("API key for Command Code Goat") as HTMLInputElement;

    fireEvent.change(commandCodeField(), { target: { value: "sk-same" } });
    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedPut).toHaveBeenCalledTimes(1);

    // Same value as the last commit: skipped, but still sitting in the field.
    fireEvent.change(commandCodeField(), { target: { value: "sk-same" } });
    await vi.advanceTimersByTimeAsync(400);
    expect(mockedPut).toHaveBeenCalledTimes(1);

    mockedLlm.mockResolvedValue(
      llmDoc({ revision: 5, providers: withoutKey("commandcode") }),
    );
    fireEvent.click(removeButton("Command Code Goat"));
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(commandCodeField().value).toBe("");

    fireEvent.change(screen.getByLabelText("API key for OpenCode Go"), {
      target: { value: "sk-other" },
    });
    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedPut).toHaveBeenCalledTimes(2);
    expect(mockedPut).toHaveBeenLastCalledWith("opencode-go", "sk-other");
  });

  it("holds the delete control while a key save is pending", async () => {
    vi.useFakeTimers();
    render(<ProvidersSection />);

    fireEvent.change(screen.getByLabelText("API key for Command Code Goat"), {
      target: { value: "sk-typed" },
    });
    expect(removeButton("Command Code Goat").disabled).toBe(true);

    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedPut).toHaveBeenCalledTimes(1);
    expect(removeButton("Command Code Goat").disabled).toBe(false);
  });

  it("holds the delete control until an in-flight removal settles", async () => {
    let finish: () => void = () => {};
    mockedDelete.mockReturnValue(
      new Promise((resolve) => {
        finish = () => resolve({ revision: 5, docs: ["llm"] });
      }),
    );
    render(<ProvidersSection />);

    fireEvent.click(removeButton("Command Code Goat"));
    expect(removeButton("Command Code Goat").disabled).toBe(true);

    fireEvent.click(removeButton("Command Code Goat"));
    expect(mockedDelete).toHaveBeenCalledTimes(1);

    finish();
    await waitFor(() =>
      expect(removeButton("Command Code Goat").disabled).toBe(false),
    );
  });

  it("re-enables the delete control when a removal fails", async () => {
    mockedDelete.mockRejectedValue(new Error("network down"));
    render(<ProvidersSection />);

    fireEvent.click(removeButton("Command Code Goat"));

    await waitFor(() =>
      expect(removeButton("Command Code Goat").disabled).toBe(false),
    );
    expect(mockedDelete).toHaveBeenCalledTimes(1);
    expect(cardFor("Command Code Goat").getAttribute("data-configured")).toBe(
      "true",
    );
  });

  it("keeps global credentials editable while a workspace turn is running", () => {
    useTurnStore.setState({
      byId: new Map([["session-1", { runState: "running" } as never]]),
    });
    try {
      render(<ProvidersSection />);
      expect(removeButton("Command Code Goat").disabled).toBe(false);
    } finally {
      useTurnStore.setState({ byId: new Map() });
    }
  });

  it("leaves models to the Models page", () => {
    render(<ProvidersSection />);
    expect(
      screen.queryByText("commandcode/deepseek/deepseek-v4-flash"),
    ).toBeNull();
  });

  it("never PUTs while a key field is empty", async () => {
    vi.useFakeTimers();
    render(<ProvidersSection />);

    await vi.advanceTimersByTimeAsync(1200);
    expect(mockedPut).not.toHaveBeenCalled();
    expect(screen.queryByText("Fix fields to save")).toBeNull();
  });

  it("saves a typed key through the provider key API only", async () => {
    vi.useFakeTimers();
    mockedLlm.mockResolvedValue(
      llmDoc({
        revision: 4,
        providers: baseProviders.map((p) =>
          p.id === "opencode-go"
            ? { ...p, configured: true, masked_api_key: "sk-***test" }
            : p,
        ),
      }),
    );
    render(<ProvidersSection />);

    fireEvent.change(screen.getByLabelText("API key for OpenCode Go"), {
      target: { value: "sk-test" },
    });
    // Debounced autosave (400ms) → PUT → refetch llm.
    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);

    expect(mockedPut).toHaveBeenCalledTimes(1);
    expect(mockedPut).toHaveBeenCalledWith("opencode-go", "sk-test");
    // The llm document is authoritative: the card turns configured from it.
    expect(useSettingsStore.getState().llm?.providers[0]?.configured).toBe(
      true,
    );
    expect(cardFor("OpenCode Go").getAttribute("data-configured")).toBe("true");
  });
});


function idsInSection(sectionTestId: string): string[] {
  const section = screen.getByTestId(sectionTestId);
  return [...section.querySelectorAll(".settings-provider-card")].map((card) => {
    const input = card.querySelector("input");
    const label = input?.getAttribute("aria-label") ?? "";
    return label.replace(/^API key for /, "");
  });
}

describe("ProvidersSection — Plan / API groups (WP-114)", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  const planFour = [
    provider({ id: "ark-coding", name: "Ark Coding", models: [] }),
    provider({ id: "ark-agent", name: "Ark Agent", models: [] }),
    provider({ id: "tencent-token", name: "Tencent Token", models: [] }),
    provider({ id: "aliyun-token", name: "Aliyun Token", models: [] }),
  ];
  const apiFour = [
    provider({ id: "openai", name: "OpenAI", models: [] }),
    provider({ id: "deepseek", name: "DeepSeek", models: [] }),
    provider({ id: "mimo", name: "MiMo", models: [] }),
    provider({ id: "zhipu", name: "Zhipu", models: [] }),
  ];

  function seed(extra: CatalogProviderDto[] = []) {
    const providers = [
      ...planFour,
      ...apiFour,
      ...extra,
      hiddenProvider,
    ];
    const doc = llmDoc({ providers });
    mockedLlm.mockResolvedValue(doc);
    useSettingsStore.setState({
      open: true,
      section: "connection",
      revision: 3,
      llm: doc,
      persistByDoc: {},
      docClock: {},
      loadError: null,
    });
  }

  it("1 plan four appear under Plan", () => {
    seed();
    render(<ProvidersSection />);
    expect(idsInSection("providers-group-plan")).toEqual([
      "Ark Coding",
      "Ark Agent",
      "Tencent Token",
      "Aliyun Token",
    ]);
  });

  it("2 openai/deepseek/mimo/zhipu appear under API", () => {
    seed();
    render(<ProvidersSection />);
    expect(idsInSection("providers-group-api")).toEqual([
      "OpenAI",
      "DeepSeek",
      "MiMo",
      "Zhipu",
    ]);
  });

  it("3 both groups have visible section headings", () => {
    seed();
    render(<ProvidersSection />);
    expect(screen.getByRole("heading", { name: "Plan" })).toBeTruthy();
    expect(screen.getByRole("heading", { name: "API" })).toBeTruthy();
    expect(screen.getByTestId("providers-group-plan").getAttribute("aria-labelledby")).toBe(
      "providers-group-plan",
    );
    expect(screen.getByTestId("providers-group-api").getAttribute("aria-labelledby")).toBe(
      "providers-group-api",
    );
  });

  it("4 moonshot-coding + moonshot land in Plan / API", () => {
    seed([
      provider({ id: "moonshot-coding", name: "Kimi Code", models: [] }),
      provider({ id: "moonshot", name: "Moonshot", models: [] }),
    ]);
    render(<ProvidersSection />);
    expect(idsInSection("providers-group-plan")).toContain("Kimi Code");
    expect(idsInSection("providers-group-api")).toContain("Moonshot");
  });

  it("5 unknown id → API group", () => {
    seed([provider({ id: "brand-new-co", name: "Brand New Co", models: [] })]);
    render(<ProvidersSection />);
    expect(idsInSection("providers-group-api")).toContain("Brand New Co");
    expect(idsInSection("providers-group-plan")).not.toContain("Brand New Co");
  });

  it("5b commandcode (Command Code Goat) → Plan", () => {
    seed([commandCodeProvider]);
    render(<ProvidersSection />);
    expect(idsInSection("providers-group-plan")).toContain("Command Code Goat");
    expect(idsInSection("providers-group-api")).not.toContain("Command Code Goat");
  });

  it("6 regression: key draft/autosave, configured grey, visible:false hidden", async () => {
    const providers = [
      ...planFour,
      provider({
        id: "openai",
        name: "OpenAI",
        configured: true,
        masked_api_key: "sk-***oa",
        models: [],
      }),
      ...apiFour.filter((p) => p.id !== "openai"),
      hiddenProvider,
    ];
    const doc = llmDoc({ providers });
    mockedLlm.mockResolvedValue(doc);
    useSettingsStore.setState({
      open: true,
      section: "connection",
      revision: 3,
      llm: doc,
      persistByDoc: {},
      docClock: {},
      loadError: null,
    });

    vi.useFakeTimers();
    render(<ProvidersSection />);
    expect(screen.queryByLabelText("API key for Hidden One")).toBeNull();
    expect(cardFor("OpenAI").getAttribute("data-configured")).toBe("true");
    expect(cardFor("Ark Coding").getAttribute("data-configured")).toBe("false");

    fireEvent.change(screen.getByLabelText("API key for Ark Coding"), {
      target: { value: "sk-ark" },
    });
    await vi.advanceTimersByTimeAsync(400);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedPut).toHaveBeenCalledWith("ark-coding", "sk-ark");
  });
});

const gatewayProvider = provider({
  id: "custom-gw",
  name: "Gateway",
  source: "custom",
  configured: true,
  masked_api_key: "sk-***gw",
  endpoint: "https://gw.example/v1",
  endpoint_type: "chat_completions",
  models: [
    catalogModel({
      ref: "custom-gw/m1",
      id: "m1",
      label: "m1",
      provider_id: "custom-gw",
      provider_name: "Gateway",
      context_window: 128000,
      context_window_max: 128000,
      max_output: 8192,
      reasoning: { low: "low", medium: "medium", high: "max" },
    }),
  ],
});

describe("ProvidersSection — custom providers", () => {
  function seedDoc(patch: Partial<LlmSettings> = {}) {
    const doc = llmDoc({ providers: [...baseProviders, gatewayProvider], ...patch });
    mockedLlm.mockReset().mockResolvedValue(doc);
    useSettingsStore.setState({
      open: true,
      section: "connection",
      revision: 3,
      llm: doc,
      persistByDoc: {},
      docClock: {},
      loadError: null,
    });
  }

  beforeEach(() => {
    mockedPostCustom.mockReset().mockResolvedValue({ revision: 4, docs: ["llm"] });
    mockedPutCustom.mockReset().mockResolvedValue({ revision: 4, docs: ["llm"] });
    mockedDeleteCustom.mockReset().mockResolvedValue({ revision: 4, docs: ["llm"] });
    seedDoc();
  });

  afterEach(() => {
    cleanup();
  });

  it("lists custom providers in the custom group with a delete control", () => {
    render(<ProvidersSection />);
    expect(idsInSection("providers-group-custom")).toContain("Gateway");
    expect(idsInSection("providers-group-plan")).not.toContain("Gateway");
    expect(
      screen.getByRole("button", { name: "Delete provider Gateway" }),
    ).toBeTruthy();
  });

  it("deletes a custom provider only after confirmation", async () => {
    render(<ProvidersSection />);

    fireEvent.click(screen.getByRole("button", { name: "Delete provider Gateway" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("Delete Gateway?");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(mockedDeleteCustom).not.toHaveBeenCalled();

    mockedLlm.mockResolvedValue(llmDoc({ revision: 4 }));
    fireEvent.click(screen.getByRole("button", { name: "Delete provider Gateway" }));
    await screen.findByRole("dialog");
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(mockedDeleteCustom).toHaveBeenCalledWith("custom-gw"));
    await waitFor(() => expect(screen.queryByLabelText("API key for Gateway")).toBeNull());
    expect(mockedDelete).not.toHaveBeenCalled();
  });

  it("shows why the custom file was not loaded", () => {
    seedDoc({
      custom_catalog: { path: "C:\\x\\custom-providers.toml", error: "bad toml" },
    });
    render(<ProvidersSection />);
    expect(screen.getByRole("alert").textContent).toContain("bad toml");
  });

  function openDialog() {
    render(<ProvidersSection />);
    fireEvent.click(screen.getByRole("button", { name: /Add custom endpoint/ }));
    return screen.getByRole("dialog");
  }

  // Required field labels carry a trailing "*".
  const REQUIRED = new Set(["Name", "ID", "Base URL", "API key"]);
  function fill(label: string, value: string) {
    const text = REQUIRED.has(label) ? `${label} *` : label;
    fireEvent.change(screen.getByLabelText(text), { target: { value } });
  }

  it("adds a custom provider through the form", async () => {
    mockedLlm.mockResolvedValue(llmDoc({ revision: 4 }));
    openDialog();
    fill("Name", "My Gateway");
    fill("Base URL", "https://api.gw.example/v1");
    fill("API key", "sk-new");
    fill("Model ID 1", "gpt-x");
    fill("Context window 1", "200000");
    fill("Max output 1", "16000");
    fireEvent.click(screen.getByRole("switch", { name: "Reasoning effort mapping 1" }));
    fill("High 1", "max");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));

    await waitFor(() => expect(mockedPostCustom).toHaveBeenCalledTimes(1));
    expect(mockedPostCustom).toHaveBeenCalledWith({
      id_suffix: "my-gateway",
      name: "My Gateway",
      endpoint: "https://api.gw.example/v1",
      endpoint_type: "chat_completions",
      api_key: "sk-new",
      models: [
        {
          id: "gpt-x",
          context_window: 200000,
          max_output: 16000,
          reasoning: { low: "low", medium: "medium", high: "max" },
        },
      ],
    });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("refuses http and taken ids before calling the backend", () => {
    openDialog();
    fill("Name", "Other");
    fill("API key", "sk-new");
    fill("Model ID 1", "m");
    fill("Base URL", "http://api.gw.example/v1");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(screen.getByRole("alert").textContent).toContain("https://");

    fill("Base URL", "https://api.gw.example/v1/chat/completions");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(screen.getByRole("alert").textContent).toContain("/chat/completions");

    fill("Base URL", "https://api.gw.example/v1");
    fill("ID", "other");
    fill("Context window 1", "8192");
    fill("Max output 1", "8192");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(screen.getByRole("alert").textContent).toContain("smaller than the context window");

    fill("Context window 1", "128000");
    fill("ID", "gw");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(screen.getByRole("alert").textContent).toContain("custom-gw already exists");
    expect(mockedPostCustom).not.toHaveBeenCalled();
  });

  it("reuses the dialog to edit a custom provider and keeps the key when left blank", async () => {
    mockedLlm.mockResolvedValue(llmDoc({ revision: 4 }));
    render(<ProvidersSection />);
    fireEvent.click(screen.getByRole("button", { name: "Edit provider Gateway" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("Edit custom endpoint");
    expect((screen.getByLabelText("ID") as HTMLInputElement).disabled).toBe(true);
    expect((screen.getByLabelText("Name *") as HTMLInputElement).value).toBe("Gateway");
    expect((screen.getByLabelText("Model ID 1") as HTMLInputElement).value).toBe("m1");

    fireEvent.change(screen.getByLabelText("Name *"), { target: { value: "Gateway v2" } });
    fireEvent.click(screen.getByRole("button", { name: "Add model" }));
    fireEvent.change(screen.getByLabelText("Model ID 2"), { target: { value: "m2" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(mockedPutCustom).toHaveBeenCalledTimes(1));
    expect(mockedPutCustom).toHaveBeenCalledWith("custom-gw", {
      name: "Gateway v2",
      endpoint: "https://gw.example/v1",
      endpoint_type: "chat_completions",
      models: [
        {
          id: "m1",
          context_window: 128000,
          max_output: 8192,
          reasoning: { low: "low", medium: "medium", high: "max" },
        },
        {
          id: "m2",
          context_window: 128000,
          max_output: 8192,
        },
      ],
    });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("keeps the dialog open with the backend's reason on failure", async () => {
    mockedPostCustom.mockRejectedValue(new Error("model 'custom-x/m': bad"));
    openDialog();
    fill("Name", "X");
    fill("Base URL", "https://x.example/v1");
    fill("API key", "sk-new");
    fill("Model ID 1", "m");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toContain("custom-x/m"),
    );
    expect(screen.getByRole("dialog")).toBeTruthy();
  });
});

describe("partitionProviders (WP-114)", () => {
  it("routes plan allowlist to plan and everything else to api", () => {
    const list = [
      provider({ id: "ark-coding", name: "A" }),
      provider({ id: "openai", name: "O" }),
      provider({ id: "opencode-go", name: "G" }),
      provider({ id: "opencode", name: "OC" }),
      provider({ id: "unknown-x", name: "U" }),
    ];
    const { plan, api, custom } = partitionProviders(list);
    expect(plan.map((p) => p.id)).toEqual(["ark-coding", "opencode-go"]);
    expect(api.map((p) => p.id)).toEqual(["openai", "opencode", "unknown-x"]);
    expect(custom).toEqual([]);
  });

  it("puts custom providers in their own group", () => {
    const { plan, api, custom } = partitionProviders([
      provider({ id: "custom-ark-coding", name: "Mine", source: "custom" }),
      provider({ id: "openai", name: "O" }),
    ]);
    expect(custom.map((p) => p.id)).toEqual(["custom-ark-coding"]);
    expect(plan).toEqual([]);
    expect(api.map((p) => p.id)).toEqual(["openai"]);
  });

  it("opencode-go and commandcode are Plan; opencode is API", () => {
    expect(providerBillingGroup("opencode-go")).toBe("plan");
    expect(providerBillingGroup("commandcode")).toBe("plan");
    expect(providerBillingGroup("opencode")).toBe("api");
  });
});
