"""Smoke test of the UniFFI interface (the same scaffolding the Swift app calls), via the
generated Python bindings. Run by scripts/ffi_smoke.sh; needs `npm run fixtures` for the RAW."""
import os
import sys
import tempfile
import time

sys.path.insert(0, sys.argv[1])
import pe_ffi  # noqa: E402  (generated)

raw = sys.argv[2]
FIELDS = ["temperature", "tint", "exposure", "contrast", "highlights", "shadows", "whites", "blacks", "vibrance", "saturation"]


def adjustments(**values):
    return pe_ffi.Adjustments(**{f: float(values.get(f, 0.0)) for f in FIELDS})

print("LibRaw", pe_ffi.libraw_version())
editor = pe_ffi.Editor()
print("GPU problem:", editor.gpu_problem())

try:
    editor.render(adjustments())
    raise SystemExit("render without a photo must fail")
except pe_ffi.EditorError.NoPhoto:
    print("render without a photo: EditorError.NoPhoto (expected)")

try:
    editor.open("/does/not/exist.cr2", 1024)
    raise SystemExit("opening a missing file must fail")
except pe_ffi.EditorError.Open as e:
    print("missing file: EditorError.Open (expected):", e)

# Hostile files are ordinary errors: garbage, and the RAW cut off after its header.
with open(raw, "rb") as f:
    header = f.read(64 * 1024)
with tempfile.TemporaryDirectory() as tmp:
    for name, content in [("garbage.cr2", b"II*\x00" + bytes(range(256)) * 8), ("truncated" + os.path.splitext(raw)[1], header)]:
        path = os.path.join(tmp, name)
        with open(path, "wb") as f:
            f.write(content)
        try:
            editor.open(path, 1024)
            raise SystemExit(f"opening {name} must fail")
        except pe_ffi.EditorError.Open as e:
            print(f"{name}: EditorError.Open (expected):", e)

summary = editor.open(raw, 1600)
print(summary)
assert summary.is_raw and summary.preview_width == 1600 and summary.camera

times = []
previous = None
for ev in [-1.0, -0.5, 0.0, 0.5, 1.0]:
    adj = adjustments(exposure=ev, contrast=20, highlights=-40, shadows=30, vibrance=20)
    t = time.perf_counter()
    frame = editor.render(adj)
    times.append((time.perf_counter() - t) * 1e3)
    assert len(frame.rgba) == frame.width * frame.height * 4
    mean = sum(frame.rgba[0::97]) / len(frame.rgba[0::97])
    if previous is not None:
        assert mean > previous, "brighter exposure must give a brighter frame"
    previous = mean
    print(f"exposure {ev:+.1f}: {frame.width}x{frame.height}, mean byte {mean:.1f}, "
          f"rust {frame.total_ms:.1f} ms (compute {frame.compute_ms:.1f}, read-back {frame.readback_ms:.1f}), "
          f"with FFI copy {times[-1]:.1f} ms")
print("FFI smoke test passed")
