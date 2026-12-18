// Small additions to LibRaw's C API, so Rust never needs the layout of LibRaw's large
// `libraw_data_t` struct (whose layout differs per platform: `long`, `time_t`, `FILE`, ...).
// Only plain C types cross the boundary; their layout is checked here and in src/lib.rs.

#include <cerrno>
#include <cstddef>
#include <cstring>
#include <new>

#include "libraw/libraw.h"

namespace {

LibRaw *processor(libraw_data_t *lr) { return static_cast<LibRaw *>(lr->parent_class); }

// Runs one decoding step and turns any C++ exception into an error code. LibRaw catches its own
// exceptions in most entry points, but not all (dcraw_process lets std::exception other than
// bad_alloc through, dcraw_make_mem_image catches nothing), and an exception unwinding into
// Rust is undefined behaviour.
template <class Step> int guarded(Step step) {
  try {
    return step();
  } catch (const std::bad_alloc &) {
    return LIBRAW_UNSUFFICIENT_MEMORY;
  } catch (...) {
    return LIBRAW_UNSPECIFIED_ERROR;
  }
}

}  // namespace

extern "C" {

// Parameters that have no setter in LibRaw's C API.
void pe_libraw_set_half_size(libraw_data_t *lr, int value) { lr->params.half_size = value; }
void pe_libraw_set_use_camera_wb(libraw_data_t *lr, int value) { lr->params.use_camera_wb = value; }
// Upper bound for the raw buffers LibRaw allocates while unpacking (LIBRAW_MAX_ALLOC_MB_DEFAULT
// otherwise); larger files fail with LIBRAW_TOO_BIG.
void pe_libraw_set_max_raw_memory_mb(libraw_data_t *lr, unsigned value) { lr->rawparams.max_raw_memory_mb = value; }

// The decoding steps of LibRaw's C API, behind `guarded`. Same arguments and results.
int pe_libraw_open_buffer(libraw_data_t *lr, const void *buffer, size_t size) {
  return guarded([&] { return processor(lr)->open_buffer(buffer, size); });
}
int pe_libraw_unpack(libraw_data_t *lr) {
  return guarded([&] { return processor(lr)->unpack(); });
}
int pe_libraw_dcraw_process(libraw_data_t *lr) {
  return guarded([&] { return processor(lr)->dcraw_process(); });
}
libraw_processed_image_t *pe_libraw_dcraw_make_mem_image(libraw_data_t *lr, int *errc) {
  libraw_processed_image_t *image = nullptr;
  *errc = guarded([&] {
    int err = LIBRAW_SUCCESS;  // only set on failure
    image = processor(lr)->dcraw_make_mem_image(&err);
    return image ? LIBRAW_SUCCESS : (err != LIBRAW_SUCCESS ? err : LIBRAW_UNSPECIFIED_ERROR);
  });
  return image;
}

// Sizes known once a file is opened (before anything large is allocated): the sensor buffer
// (raw_*) and the visible image (width, height). `colors` is the number of colour planes.
struct pe_libraw_sizes {
  unsigned raw_width;
  unsigned raw_height;
  unsigned width;
  unsigned height;
  unsigned colors;
};

void pe_libraw_get_sizes(const libraw_data_t *lr, pe_libraw_sizes *out) {
  out->raw_width = lr->sizes.raw_width;
  out->raw_height = lr->sizes.raw_height;
  out->width = lr->sizes.width;
  out->height = lr->sizes.height;
  out->colors = lr->idata.colors > 0 ? unsigned(lr->idata.colors) : 0u;
}

// Size of the image `dcraw_make_mem_image` will allocate (after rotation and stretching).
void pe_libraw_get_output_size(libraw_data_t *lr, unsigned *width, unsigned *height) {
  int w = 0, h = 0, colors = 0, bps = 0;
  processor(lr)->get_mem_image_format(&w, &h, &colors, &bps);
  *width = w > 0 ? unsigned(w) : 0u;
  *height = h > 0 ? unsigned(h) : 0u;
}

// Camera data of the opened file. Keep in sync with `PhotoInfo` in src/lib.rs.
struct pe_libraw_photo_info {
  char make[64];
  char model[64];
  float iso_speed;
  float shutter;
  float aperture;
  float focal_len;
};

static void copy_c_string(char (&dest)[64], const char (&src)[64]) {
  std::memcpy(dest, src, sizeof dest);
  dest[sizeof dest - 1] = '\0';
}

void pe_libraw_get_photo_info(const libraw_data_t *lr, pe_libraw_photo_info *out) {
  copy_c_string(out->make, lr->idata.make);
  copy_c_string(out->model, lr->idata.model);
  out->iso_speed = lr->other.iso_speed;
  out->shutter = lr->other.shutter;
  out->aperture = lr->other.aperture;
  out->focal_len = lr->other.focal_len;
}

}  // extern "C"

// The Rust declarations in src/lib.rs assume exactly these layouts.
static_assert(sizeof(pe_libraw_sizes) == 20, "pe_libraw_sizes layout");
static_assert(sizeof(pe_libraw_photo_info) == 144, "pe_libraw_photo_info layout");
static_assert(sizeof(libraw_processed_image_t) == 20, "libraw_processed_image_t size");
static_assert(offsetof(libraw_processed_image_t, data_size) == 12, "libraw_processed_image_t.data_size");
static_assert(offsetof(libraw_processed_image_t, data) == 16, "libraw_processed_image_t.data");
