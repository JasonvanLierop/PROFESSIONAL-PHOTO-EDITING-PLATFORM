/**
 * Public API of the develop module: what the app's components, state and shared helpers use.
 * Components, state and src/lib import modules only through this file (enforced by ESLint);
 * modules and workers import each other's files directly, which keeps worker bundles small
 * and avoids import cycles between modules.
 */
export { analyzeImage } from "./auto";
export type { AutoAnalysis } from "./auto";
export { conversionMatrix, decode, encode } from "./color";
export { CROP_ASPECTS, cropToAspect } from "./crop";
export { boxCorners, boxToCrop, CROP_HANDLES, cropToBox, limitToImage, MIN_CROP_FRACTION, fitRotated, moveBox, overshoot, resizeBox, straightenCrop, type CropBox, type CropHandle } from "./cropBox";
export { applyPointColors, MAX_POINT_COLORS, newPointColor, pickedToWorkingHsv, pointColorWeight, sanitizePointColors, swatchCss, type PointColor } from "./pointColor";
export { MonotoneCurve } from "./curve";
export { canRedo, canUndo, commitEdit, createEditDocument, isEdited } from "./editDocument";
export type { EditDocument } from "./editDocument";
export * as editDocument from "./editDocument";
export { FillPrefetcher } from "./fillTask";
export { computeHistogram } from "./histogram";
export type { Histogram } from "./histogram";
export { COMPONENT_LABELS, LOCAL_SLIDERS, brushUsage, newComponent, newMask, strokeFits } from "./masks";
export type { BrushStroke, ComponentMode, ComponentType, LinearComponent, Mask, MaskComponent, RadialComponent } from "./masks";
export { imageToOutput, outputToImage } from "./pipeline/geometry";
export { downscaleImage, linear16ToWorking } from "./pipeline/convert";
export type { FloatImage } from "./pipeline/image";
export type { PixelRect } from "./pipeline/window";
export { buildRenderParams } from "./pipeline/params";
export type { RenderContext, RenderParams } from "./pipeline/params";
export { findSpotSource } from "./pipeline/retouchOps";
export { createPreviewRenderer, previewRendererKind, STATS_PROXY_SIZE } from "./previewRenderer";
export { DetailRenderer } from "./detailRenderer";
export type { PreviewRenderer } from "./previewRenderer";
export { PROFILES } from "./profiles";
export { MAX_RETOUCH_AREA, SPOT_LABELS, fitsBudget, hasSource, newSpot, retouchArea, spotCost } from "./retouch";
export type { RetouchSpot, SpotKind } from "./retouch";
export { COLOR_BANDS, PHOTO_SPECIFIC_GROUPS, RANGES, SETTINGS_GROUPS, beforeSettings, cloneSettings, copyGroups, defaultSettings, defaultSettingsFor, getPath, leafPaths, setPath } from "./settings";
export type { BackgroundMode, BackgroundSubject, ColorBand, CropAspect, CurvePoint, DeepPartial, DevelopSettings, SettingsGroupId, WhiteBalanceMode } from "./settings";
export { autoEnhance, measureForSuggestions, suggestEdits } from "./suggestions";
export type { PhotoMeasures, SuggestionId } from "./suggestions";
