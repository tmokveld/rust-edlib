/* Compile against the baseline header. Use only the original ABI 1 API. */
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#elif defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include "check.h"
#include <string.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <sys/stat.h>
#endif

/* Inspect the loaded image, without opening a second copy. Compare file
 * identities on Unix so symlinks in the build directory don't matter. */
static void check_runtime(const char *path) {
#ifdef _WIN32
    CHECK(GetModuleHandleA(path) != NULL);
#else
    Dl_info image;
    struct stat loaded, staged;
    CHECK(dladdr(dlsym(RTLD_DEFAULT, "rust_edlib_abi_version"), &image) != 0);
    CHECK(stat(image.dli_fname, &loaded) == 0 && stat(path, &staged) == 0);
    CHECK(loaded.st_dev == staged.st_dev && loaded.st_ino == staged.st_ino);
#endif
}

static int32_t visit(void *context, size_t index, size_t end, size_t score) {
    size_t *calls = context;
    CHECK(index == 0 && end == 6 && score == 0);
    ++*calls;
    return 1;
}

int main(int argc, char **argv) {
    struct { rust_edlib_options prefix; uint64_t guard; } storage;
    rust_edlib_options *o = &storage.prefix;
    uint8_t query[] = "ABCD", target[] = "zzABqD";
    rust_edlib_results *r;
    rust_edlib_hit hit;
    rust_edlib_string cigar;
    rust_edlib_infix *prepared;
    size_t calls = 0;

    CHECK(argc == 2);
    check_runtime(argv[1]);
    CHECK(rust_edlib_abi_version() == RUST_EDLIB_ABI_VERSION);
    memset(&storage, 0xff, sizeof storage);
    CHECK(rust_edlib_options_init(o, sizeof *o) == RUST_EDLIB_OK);
    CHECK(o->struct_size == sizeof *o && storage.guard == UINT64_MAX);
    CHECK(o->mode == RUST_EDLIB_GLOBAL && !o->has_cutoff && !o->has_hint);
    CHECK(!o->cutoff && !o->hint && !o->equalities && !o->equality_count);
    o->mode = RUST_EDLIB_INFIX;
    o->has_cutoff = 1;
    CHECK(rust_edlib_align(STR(query), STR(target), o, &r) == RUST_EDLIB_MISS && !r);
    o->cutoff = 1;
    CHECK(rust_edlib_align(STR(query), STR(target), o, &r) == RUST_EDLIB_OK && r);
    CHECK(storage.guard == UINT64_MAX);
    CHECK(rust_edlib_infix_new(STR(query), NULL, 0, &prepared) == RUST_EDLIB_OK);

    /* Neither handle may depend on the caller's input buffers. */
    memset(query, 0, sizeof query);
    memset(target, 0, sizeof target);
    CHECK(rust_edlib_results_count(r) == 1);
    CHECK(rust_edlib_results_get(r, 0, &hit) == RUST_EDLIB_OK);
    CHECK(hit.has_start && hit.has_path && hit.location.score == 1);
    CHECK(hit.location.query_start == 0 && hit.location.query_end == 4);
    CHECK(hit.location.target_start == 2 && hit.location.target_end == 6);
    CHECK(rust_edlib_results_cigar(r, 0, RUST_EDLIB_EXTENDED, &cigar) == RUST_EDLIB_OK);
    CHECK(cigar.len == 6 && !strcmp(cigar.data, "2=1X1="));
    rust_edlib_results_free(r);

    CHECK(rust_edlib_infix_endpoints(prepared, STR("zzABCDABCD"), 0, visit, &calls) == RUST_EDLIB_STOPPED);
    CHECK(calls == 1);
    rust_edlib_infix_free(prepared);
    return 0;
}
