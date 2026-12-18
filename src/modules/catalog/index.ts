/**
 * Public API of the catalog module: what the app's components, state and shared helpers use.
 * Components, state and src/lib import modules only through this file (enforced by ESLint);
 * modules and workers import each other's files directly, which keeps worker bundles small
 * and avoids import cycles between modules.
 */
export { openCatalog } from "./db";
export type { CatalogDb } from "./db";
export { applyKeywordChange, parseKeywords } from "./keywords";
export { cameraName, cameraNames, captureTime, collapseStacks, dateRuleDay, dateRuleValue, formatShutter, lensNames, matchesFilter, matchesSmartCollection, parseShutter, sortPhotos } from "./query";
export type { PhotoFilter, SortKey } from "./query";
export { RENAME_TEMPLATES, planRename } from "./rename";
export { addPhoto, getEdit, getOriginal, getPresetFile, getPreviews, getValue, putEdit, putPreviews, savePreset, setValue, updateValue } from "./repository";
export * as repository from "./repository";
export { developsAsRaw } from "./types";
export type { Album, ColorLabel, Photo, PhotoMetadata, PickFlag, SmartField, SmartRule } from "./types";
