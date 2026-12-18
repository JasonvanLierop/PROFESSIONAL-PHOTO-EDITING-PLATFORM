/**
 * Public API of the ai module: what the app's components, state and shared helpers use.
 * Components, state and src/lib import modules only through this file (enforced by ESLint);
 * modules and workers import each other's files directly, which keeps worker bundles small
 * and avoids import cycles between modules.
 */
export { aiMasks } from "./aiMasks";
export { segmentationInput } from "./input";
export type { LabelRequest, LabelResponse } from "./labelTypes";
export { Labeler } from "./labeler";
export { LABELS_VERSION } from "./labels";
export { AI_TARGETS, AI_TARGET_LABELS } from "./targets";
export type { AiTarget } from "./targets";
export {
  CLOUD_AI_KEY,
  CLOUD_AI_MODEL,
  CLOUD_AI_PROVIDER,
  CLOUD_IMAGE_SIZE,
  CloudAiError,
  cloudAiReady,
  imageForCloud,
  readCloudAiSettings,
  suggestMetadata,
} from "./cloud";
export type { CloudAiSettings, MetadataSuggestion } from "./cloud";
