import { afterEach, describe, expect, it, vi } from "vitest";
import { SYNCED_SETTING_KEYS } from "@/modules/sync/tables";
import { CLOUD_AI_KEY, CLOUD_AI_MODEL, CloudAiError, cloudAiReady, parseSuggestion, readCloudAiSettings, suggestMetadata, SUGGESTION_SCHEMA } from "./cloud";
import { requestSuggestion } from "./cloudRequest";

const READY = { apiKey: "sk-ant-test", consentedAt: 1 };

/** Answers every request with `status` and `body`, recording the requests. */
function stubFetch(status: number, body: unknown) {
  const requests: Array<{ url: string; headers: Headers; body: Record<string, unknown> }> = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      requests.push({ url: String(input), headers: new Headers(init?.headers), body: JSON.parse(String(init?.body)) });
      return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "request-id": "req_test" } });
    }),
  );
  return requests;
}

const message = (text: string, stop_reason = "end_turn") => ({
  id: "msg_test",
  type: "message",
  role: "assistant",
  model: CLOUD_AI_MODEL,
  content: [{ type: "text", text }],
  stop_reason,
  stop_sequence: null,
  usage: { input_tokens: 1, output_tokens: 1 },
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

describe("cloud AI settings", () => {
  it("is ready only with a saved key and an agreement", () => {
    expect(cloudAiReady(readCloudAiSettings(undefined))).toBe(false);
    expect(cloudAiReady(readCloudAiSettings({ apiKey: "  ", consentedAt: 1 }))).toBe(false);
    expect(cloudAiReady(readCloudAiSettings({ apiKey: "sk-ant-x", consentedAt: null }))).toBe(false);
    expect(readCloudAiSettings({ apiKey: " sk-ant-x ", consentedAt: 5 })).toEqual({ apiKey: "sk-ant-x", consentedAt: 5 });
    expect(cloudAiReady(readCloudAiSettings({ apiKey: "sk-ant-x", consentedAt: 5 }))).toBe(true);
  });

  it("keeps the key and the agreement on this device: they are not synced", () => {
    expect(SYNCED_SETTING_KEYS).not.toContain(CLOUD_AI_KEY);
  });
});

describe("parsing suggestions", () => {
  it("tidies the answer: trimmed text, lowercased keywords without duplicates, limited counts", () => {
    const keywords = [" Beach ", "beach", "Sunset", "", 7, ...Array.from({ length: 40 }, (_, i) => `word ${i}`)];
    const s = parseSuggestion(JSON.stringify({ title: "  Evening\n at the sea ", caption: "Waves.", keywords }));
    expect(s.title).toBe("Evening at the sea");
    expect(s.caption).toBe("Waves.");
    expect(s.keywords.slice(0, 3)).toEqual(["beach", "sunset", "word 0"]);
    expect(s.keywords).toHaveLength(25);
  });

  it("rejects answers that are not the expected JSON", () => {
    expect(() => parseSuggestion("Here are some keywords: beach")).toThrow(CloudAiError);
    expect(() => parseSuggestion(JSON.stringify({ title: "x", keywords: [] }))).toThrow(CloudAiError);
    expect(() => parseSuggestion(JSON.stringify({ title: "x", caption: "y", keywords: "beach" }))).toThrow(CloudAiError);
  });
});

describe("requesting suggestions", () => {
  it("sends one image and the instruction to the Messages API with the user's key and a JSON schema", async () => {
    const requests = stubFetch(200, message(JSON.stringify({ title: "Dog", caption: "A dog on grass.", keywords: ["dog", "grass"] })));
    const s = await requestSuggestion("AAAA", READY);
    expect(s).toEqual({ title: "Dog", caption: "A dog on grass.", keywords: ["dog", "grass"] });
    expect(requests).toHaveLength(1);
    const [r] = requests;
    expect(r.url).toBe("https://api.anthropic.com/v1/messages");
    expect(r.headers.get("authorization")).toBe("Bearer sk-ant-test"); // the SDK sends the key as a bearer token
    expect(r.headers.get("anthropic-dangerous-direct-browser-access")).toBe("true");
    expect(r.headers.get("anthropic-beta")).toContain("server-side-fallback-2026-07-01");
    expect(r.body.model).toBe(CLOUD_AI_MODEL);
    expect(r.body.fallbacks).toBe("default");
    expect(r.body.output_config).toEqual({ effort: "low", format: { type: "json_schema", schema: SUGGESTION_SCHEMA } });
    const content = (r.body.messages as Array<{ content: Array<Record<string, unknown>> }>)[0].content;
    expect(content[0]).toEqual({ type: "image", source: { type: "base64", media_type: "image/jpeg", data: "AAAA" } });
    expect(content[1].type).toBe("text");
    expect(content).toHaveLength(2);
  });

  it("sends nothing without a key or without the agreement", async () => {
    const requests = stubFetch(200, message("{}"));
    await expect(requestSuggestion("AAAA", { apiKey: "sk-ant-test", consentedAt: null })).rejects.toThrow(CloudAiError);
    await expect(requestSuggestion("AAAA", { apiKey: "", consentedAt: 1 })).rejects.toThrow(CloudAiError);
    expect(requests).toHaveLength(0);
  });

  it("sends nothing in the local-only app, even with a key and the agreement", async () => {
    vi.stubEnv("NEXT_PUBLIC_BUILD_TARGET", "local");
    const requests = stubFetch(200, message("{}"));
    await expect(suggestMetadata("AAAA", READY)).rejects.toThrow("cloud AI is not available");
    expect(requests).toHaveLength(0);
  });

  it("explains a rejected key and a declined request", async () => {
    stubFetch(401, { type: "error", error: { type: "authentication_error", message: "invalid x-api-key" } });
    await expect(requestSuggestion("AAAA", READY)).rejects.toThrow("The API key was not accepted.");
    stubFetch(200, message("", "refusal"));
    await expect(requestSuggestion("AAAA", READY)).rejects.toThrow("The model declined to describe this photo.");
  });
});
