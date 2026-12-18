import { describe, expect, it } from "vitest";
import { resolveEffectiveSettings } from "./profiles";
import { defaultSettings, type DevelopSettings } from "./settings";

function vintage(profileAmount: number): DevelopSettings {
  return { ...defaultSettings(), profile: "vintage", profileAmount };
}

describe("resolveEffectiveSettings", () => {
  it("scales the look by Profile Amount", () => {
    const { effective, baseContrast } = resolveEffectiveSettings(vintage(50), true);
    expect(effective.color.saturation).toBe(-9);
    expect(baseContrast).toBe(5);
  });

  it("clamps Profile Amount into its slider range before using it", () => {
    const atMax = resolveEffectiveSettings(vintage(200), true);
    expect(resolveEffectiveSettings(vintage(260), true)).toEqual(atMax);
    expect(atMax.effective.color.saturation).toBe(-36);

    const atZero = resolveEffectiveSettings(vintage(0), true);
    expect(resolveEffectiveSettings(vintage(-50), true)).toEqual(atZero);
    expect(atZero.baseContrast).toBe(0);
  });

  it("treats a non-finite Profile Amount as zero", () => {
    expect(resolveEffectiveSettings(vintage(Number.NaN), true)).toEqual(resolveEffectiveSettings(vintage(0), true));
  });
});
