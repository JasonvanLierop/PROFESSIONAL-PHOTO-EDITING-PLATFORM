import Anthropic from "@anthropic-ai/sdk";
import { CLOUD_AI_MODEL, CloudAiError, cloudAiReady, INSTRUCTION, parseSuggestion, SUGGESTION_SCHEMA, type CloudAiSettings, type MetadataSuggestion } from "./cloud";

/**
 * The cloud AI request (see cloud.ts). Kept apart because it loads the Anthropic API client:
 * the app imports this module only when the user asks for suggestions (suggestMetadata), and
 * never in the installable app.
 */

/** Asks Claude for suggestions for one photo (`jpeg`: base64 JPEG data, at most CLOUD_IMAGE_SIZE px). */
export async function requestSuggestion(jpeg: string, settings: CloudAiSettings, signal?: AbortSignal): Promise<MetadataSuggestion> {
  if (!cloudAiReady(settings)) throw new CloudAiError("Save an API key and agree to what is sent first.");
  // The key is the user's own and stays in their browser; requests go straight to the API.
  // The API itself, whatever the environment says (no proxy or other base URL from it).
  const client = new Anthropic({ apiKey: settings.apiKey, baseURL: "https://api.anthropic.com", dangerouslyAllowBrowser: true });
  let response: Anthropic.Beta.BetaMessage;
  try {
    response = await client.beta.messages.create(
      {
        model: CLOUD_AI_MODEL,
        max_tokens: 16000,
        // A short, simple answer: little reasoning needed.
        output_config: { effort: "low", format: { type: "json_schema", schema: SUGGESTION_SCHEMA } },
        // A request the model declines is answered by the fallback the API chooses.
        betas: ["server-side-fallback-2026-07-01"],
        fallbacks: "default",
        messages: [
          {
            role: "user",
            content: [
              { type: "image", source: { type: "base64", media_type: "image/jpeg", data: jpeg } },
              { type: "text", text: INSTRUCTION },
            ],
          },
        ],
      },
      { signal },
    );
  } catch (error) {
    throw describeError(error);
  }
  if (response.stop_reason === "refusal") throw new CloudAiError("The model declined to describe this photo.");
  if (response.stop_reason === "max_tokens") throw new CloudAiError("The answer was cut off.");
  const text = response.content.flatMap((b) => (b.type === "text" ? [b.text] : [])).join("");
  return parseSuggestion(text);
}

function describeError(error: unknown): Error {
  if (error instanceof Anthropic.APIUserAbortError) return error;
  if (error instanceof Anthropic.AuthenticationError) return new CloudAiError("The API key was not accepted.");
  if (error instanceof Anthropic.PermissionDeniedError) return new CloudAiError("This API key may not use the model.");
  if (error instanceof Anthropic.RateLimitError) return new CloudAiError("Too many requests for this API key; try again later.");
  if (error instanceof Anthropic.APIConnectionError) return new CloudAiError("The Anthropic API could not be reached.");
  if (error instanceof Anthropic.APIError) return new CloudAiError(`The Anthropic API answered with an error (${error.status ?? "unknown"}).`);
  return error instanceof Error ? error : new Error(String(error));
}
