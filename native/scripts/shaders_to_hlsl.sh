#!/usr/bin/env bash
# Translates pe-develop's GPU shader to HLSL, one file per compute entry point, the way wgpu does
# for Direct3D 12 (naga, shader model 5.1). The CI job `shaders-fxc` then compiles each file with
# FXC, Direct3D's default compiler, which rejects some valid shaders (see issue #23).
#
# Usage: native/scripts/shaders_to_hlsl.sh <output dir>   (needs `naga`: cargo install naga-cli)
set -euo pipefail

out=${1:?usage: shaders_to_hlsl.sh <output dir>}
crate="$(cd "$(dirname "$0")/../crates/pe-develop" && pwd)"
mkdir -p "$out"

# The shader is the concatenation in gpu.rs's SHADER constant, in that order.
sources=$(sed -n '/^const SHADER: &str = concat!(/,/^);/p' "$crate/src/gpu.rs" | grep -o 'shaders/[a-z_]*\.wgsl')
[[ -n "$sources" ]] || { echo "no shader sources found in gpu.rs" >&2; exit 1; }
wgsl="$out/develop.wgsl"
(cd "$crate/src" && cat $sources) > "$wgsl"

entries=$(grep -A1 '^@compute' "$wgsl" | grep -o '^fn [a-z_0-9]*' | cut -d' ' -f2)
[[ -n "$entries" ]] || { echo "no compute entry points found" >&2; exit 1; }
for entry in $entries; do
  naga --shader-model 51 --entry-point "$entry" --shader-stage compute "$wgsl" "$out/$entry.hlsl"
done
echo "$entries" > "$out/entries.txt"
echo "translated $(wc -l < "$out/entries.txt") entry points: $(echo $entries)"
