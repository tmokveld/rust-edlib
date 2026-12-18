#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE /* RTLD_NOLOAD under strict C99 */
#elif defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include "check.h"
#include <fenv.h>
#include <math.h>
#include <string.h>

#ifdef RUST_EDLIB_RUNTIME
#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#endif

static void exports(void) {
#ifdef _WIN32
    HMODULE image = GetModuleHandleA(RUST_EDLIB_RUNTIME);
#define V1(result, name, args) CHECK(GetProcAddress(image, #name) != NULL);
#else
    void *image = dlopen(RUST_EDLIB_RUNTIME, RTLD_NOW | RTLD_NOLOAD);
#define V1(result, name, args) CHECK(dlsym(image, #name) != NULL);
#endif
    CHECK(image != NULL);
#include "v1.inc"
#undef V1
#ifndef _WIN32
    CHECK(dlclose(image) == 0);
#endif
}
#endif

static void location(rust_edlib_location loc, size_t score, size_t query_len, size_t start, size_t end) {
    CHECK(loc.score == score);
    CHECK(loc.query_start == 0 && loc.query_end == query_len);
    CHECK(loc.target_start == start && loc.target_end == end);
}

static const char *cigar(const rust_edlib_results *r, size_t index, uint32_t format, const char *expected) {
    rust_edlib_string s;
    CHECK(rust_edlib_results_cigar(r, index, format, &s) == RUST_EDLIB_OK);
    CHECK(s.data && s.len == strlen(expected));
    CHECK(!memcmp(s.data, expected, s.len + 1));
    return s.data;
}

static rust_edlib_stats path(const rust_edlib_results *r, size_t index, size_t score, size_t query_len,
                             size_t start, size_t end, const char *extended) {
    rust_edlib_hit h;
    rust_edlib_stats stats;
    CHECK(rust_edlib_results_get(r, index, &h) == RUST_EDLIB_OK);
    CHECK(h.has_start == 1 && h.has_path == 1);
    location(h.location, score, query_len, start, end);
    cigar(r, index, RUST_EDLIB_EXTENDED, extended);
#ifdef FE_INVALID
    CHECK(feclearexcept(FE_INVALID) == 0);
#endif
    CHECK(rust_edlib_results_stats(r, index, &stats) == RUST_EDLIB_OK);
#ifdef FE_INVALID
    /* Undefined ratios must return quiet NaNs without evaluating 0.0 / 0.0. */
    CHECK(fetestexcept(FE_INVALID) == 0);
#endif
    CHECK(stats.insertions + stats.deletions + stats.mismatches == score);
    CHECK(stats.aligned_columns == stats.matches + score);
    CHECK(stats.gap_opens == stats.insertion_runs + stats.deletion_runs);
    return stats;
}

/* Use unambiguous optima here: different operations can break ties differently. */
static rust_edlib_stats pair(rust_edlib_bytes q, rust_edlib_bytes t, const rust_edlib_options *o,
                             size_t score, size_t start, size_t end, const char *extended) {
    size_t value;
    rust_edlib_location loc;
    rust_edlib_results *r;
    rust_edlib_stats stats;
    CHECK(rust_edlib_score(q, t, o, &value) == RUST_EDLIB_OK && value == score);
    CHECK(rust_edlib_locate(q, t, o, &loc) == RUST_EDLIB_OK);
    location(loc, score, q.len, start, end);
    CHECK(rust_edlib_align(q, t, o, &r) == RUST_EDLIB_OK && rust_edlib_results_count(r) == 1);
    stats = path(r, 0, score, q.len, start, end, extended);
    rust_edlib_results_free(r);
    return stats;
}

static void rejected(rust_edlib_bytes q, rust_edlib_bytes t, const rust_edlib_options *o, rust_edlib_status status) {
    size_t value;
    rust_edlib_location loc;
    rust_edlib_results *r = (void *)&r; /* Non-NULL marker, not a live handle. */
    CHECK(rust_edlib_score(q, t, o, &value) == status);
    CHECK(rust_edlib_locate(q, t, o, &loc) == status);
    CHECK(rust_edlib_align(q, t, o, &r) == status && !r);
    r = (void *)&r;
    CHECK(rust_edlib_align_all(q, t, o, RUST_EDLIB_PATH, &r) == status && !r);
}

static void alignments(void) {
    uint8_t q[256], t[256];
    const rust_edlib_equality pairs[] = { { 'A', 'N' }, { 'N', 'C' }, { 0, 255 } };
    rust_edlib_options o;
    rust_edlib_stats s;
    size_t i;
    for (i = 0; i < sizeof q; ++i) q[i] = t[i] = (uint8_t)i;
    t[129] = 0;
    pair(bytes(q, sizeof q), bytes(t, sizeof t), NULL, 1, 0, 256, "129=1X126=");
    s = pair(empty, empty, NULL, 0, 0, 0, "");
    CHECK(!s.aligned_columns && !s.gap_opens);
    CHECK(isnan(s.identity) && isnan(s.query_coverage) && isnan(s.target_coverage));
    s = pair(empty, STR("abc"), NULL, 3, 0, 3, "3D");
    CHECK(!s.identity && isnan(s.query_coverage) && s.target_coverage == 1);
    s = pair(STR("abc"), empty, NULL, 3, 0, 0, "3I");
    CHECK(!s.identity && s.query_coverage == 1 && isnan(s.target_coverage));
    s = pair(STR("AxxBCyDE"), STR("ABCDE"), NULL, 3, 0, 5, "1=2I2=1I2=");
    CHECK(s.matches == 5 && s.insertions == 3 && !s.deletions && !s.mismatches);
    CHECK(s.insertion_runs == 2 && !s.deletion_runs && s.gap_opens == 2);
    CHECK(s.aligned_columns == 8 && s.identity == 5.0 / 8 && s.query_coverage == 1 && s.target_coverage == 1);

    CHECK(rust_edlib_options_init(&o, sizeof o) == RUST_EDLIB_OK);
    o.has_cutoff = 1;
    rejected(STR("A\0B"), STR("A\0C"), &o, RUST_EDLIB_MISS);
    o.mode = RUST_EDLIB_PREFIX;
    pair(STR("AC"), STR("ACGT"), &o, 0, 0, 2, "2=");
    o.mode = RUST_EDLIB_SUFFIX;
    pair(STR("GT"), STR("ACGT"), &o, 0, 2, 4, "2=");
    o.cutoff = 1;
    pair(STR("AC"), STR("XXC"), &o, 1, 1, 3, "1X1="); /* Longest tied suffix. */
    o.mode = RUST_EDLIB_INFIX;
    s = pair(STR("ACGTAC"), STR("TTACGATACGG"), &o, 1, 2, 9, "3=1D3=");
    CHECK(s.matches == 6 && !s.insertions && s.deletions == 1 && !s.mismatches);
    CHECK(!s.insertion_runs && s.deletion_runs == 1 && s.gap_opens == 1);
    CHECK(s.identity == 6.0 / 7 && s.query_coverage == 1 && s.target_coverage == 7.0 / 11);

    o.mode = RUST_EDLIB_GLOBAL;
    o.equalities = pairs;
    o.equality_count = 3;
    s = pair(STR("NA\0A"), STR("AN\xff" "C"), &o, 1, 0, 4, "3=1X");
    CHECK(s.matches == 3 && s.mismatches == 1 && s.identity == 0.75);
    o.cutoff = 0;
    pair(STR("NA\xff"), STR("AN\0"), &o, 0, 0, 3, "3=");
    rejected(STR("A"), STR("C"), &o, RUST_EDLIB_MISS); /* A ~ N ~ C does not chain. */
}

/* ACGT...A against CNTN...: every A/G costs an edit. Deleting the
 * leading A and substituting the others achieves that bound. */
static void multiword(void) {
    uint8_t q[4097], t[4096];
    rust_edlib_bytes query = bytes(q, sizeof q), target = bytes(t, sizeof t);
    rust_edlib_options o;
    rust_edlib_results *r;
    rust_edlib_infix *prepared;
    rust_edlib_hit hit;
    rust_edlib_stats stats;
    size_t i, score;
    for (i = 0; i < sizeof q; ++i) q[i] = (uint8_t)"ACGT"[i % 4];
    for (i = 0; i < sizeof t; ++i) t[i] = (uint8_t)"CNTN"[i % 4];

    CHECK(rust_edlib_options_init(&o, sizeof o) == RUST_EDLIB_OK);
    o.has_cutoff = 1;
    o.cutoff = 2048;
    CHECK(rust_edlib_score(query, target, &o, &score) == RUST_EDLIB_MISS);
    o.cutoff = 2049;
    CHECK(rust_edlib_score(query, target, &o, &score) == RUST_EDLIB_OK && score == 2049);
    CHECK(rust_edlib_align_all(query, target, &o, RUST_EDLIB_PATH, &r) == RUST_EDLIB_OK);
    CHECK(rust_edlib_results_get(r, 0, &hit) == RUST_EDLIB_OK && hit.has_path && hit.has_start);
    location(hit.location, 2049, sizeof q, 0, sizeof t);
    CHECK(rust_edlib_results_stats(r, 0, &stats) == RUST_EDLIB_OK);
    CHECK(stats.matches == 2048 && stats.mismatches == 2048 && stats.insertions == 1 && !stats.deletions);
    rust_edlib_results_free(r);

    CHECK(rust_edlib_infix_new(query, NULL, 0, &prepared) == RUST_EDLIB_OK);
    CHECK(rust_edlib_infix_score(prepared, target, SIZE_MAX, &score) == RUST_EDLIB_OK && score == 2049);
    CHECK(rust_edlib_infix_score(prepared, target, 2048, &score) == RUST_EDLIB_MISS);
    rust_edlib_infix_free(prepared);
}

static void reports(void) {
    rust_edlib_options o;
    rust_edlib_results *r;
    rust_edlib_hit h;
    rust_edlib_string text;
    rust_edlib_stats stats;
    uint8_t word[64];
    uint32_t task;
    size_t i, len;
    CHECK(rust_edlib_options_init(&o, sizeof o) == RUST_EDLIB_OK);
    o.mode = RUST_EDLIB_INFIX;
    for (task = RUST_EDLIB_DISTANCE; task <= RUST_EDLIB_PATH; ++task) {
        CHECK(rust_edlib_align_all(STR("AC"), STR("XXCXXC"), &o, task, &r) == RUST_EDLIB_OK);
        CHECK(rust_edlib_results_count(r) == 2);
        for (i = 0; i < 2; ++i) {
            CHECK(rust_edlib_results_get(r, i, &h) == RUST_EDLIB_OK);
            CHECK(h.location.score == 1 && !h.location.query_start && h.location.query_end == 2);
            CHECK(h.location.target_end == 3 + 3 * i);
            CHECK(h.has_start == (task != RUST_EDLIB_DISTANCE));
            if (h.has_start) CHECK(h.location.target_start == 1 + 3 * i); /* XC, not just C. */
            CHECK(h.has_path == (task == RUST_EDLIB_PATH && i == 0));
            if (h.has_path) {
                stats = path(r, i, 1, 2, 1, 3, "1X1=");
                CHECK(stats.mismatches == 1 && stats.target_coverage == 2.0 / 6);
            } else {
                CHECK(rust_edlib_results_cigar(r, i, RUST_EDLIB_STANDARD, &text) == RUST_EDLIB_NO_PATH);
                CHECK(rust_edlib_results_stats(r, i, &stats) == RUST_EDLIB_NO_PATH);
            }
        }
        rust_edlib_results_free(r);
    }
    CHECK(rust_edlib_align_all(empty, STR("AC"), &o, RUST_EDLIB_PATH, &r) == RUST_EDLIB_OK);
    CHECK(rust_edlib_results_count(r) == 3);
    CHECK(rust_edlib_results_get(r, 2, &h) == RUST_EDLIB_OK && h.has_start && !h.has_path);
    location(h.location, 0, 0, 2, 2);
    CHECK(rust_edlib_results_get(r, 3, &h) == RUST_EDLIB_OUT_OF_RANGE);
    CHECK(rust_edlib_results_stats(r, SIZE_MAX, &stats) == RUST_EDLIB_OUT_OF_RANGE);
    stats = path(r, 0, 0, 0, 0, 0, "");
    CHECK(isnan(stats.identity) && isnan(stats.query_coverage) && !stats.target_coverage);
    CHECK(rust_edlib_results_get(r, 1, &h) == RUST_EDLIB_OK && h.has_start && !h.has_path);
    location(h.location, 0, 0, 1, 1);
    rust_edlib_results_free(r);

    /* On tied disjoint inputs only the full-word query omits offset zero. */
    memset(word, 'A', sizeof word);
    for (i = 0; i < 2; ++i) {
        o.mode = i ? RUST_EDLIB_INFIX : RUST_EDLIB_PREFIX;
        for (len = 63; len <= 64; ++len) {
            size_t first = len == 64;
            size_t end;
            CHECK(rust_edlib_align_all(bytes(word, len), STR("BB"), &o, RUST_EDLIB_LOCATIONS, &r) == RUST_EDLIB_OK);
            CHECK(rust_edlib_results_count(r) == 3 - first);
            for (end = first; end <= 2; ++end) {
                CHECK(rust_edlib_results_get(r, end - first, &h) == RUST_EDLIB_OK && h.has_start);
                location(h.location, len, len, 0, end);
            }
            rust_edlib_results_free(r);
        }
    }
}

static void batches(void) {
    uint8_t query[] = "ABCD", first[] = "ABqD";
    rust_edlib_bytes q = STR(query), targets[] = { STR(first), empty, q, STR("ABXCD") };
    rust_edlib_options o;
    rust_edlib_results *r;
    rust_edlib_hit h;
    rust_edlib_stats stats;
    rust_edlib_string text;
    const char *borrowed;
    struct { rust_edlib_score_result rows[4]; uint64_t guard; } out;
    CHECK(rust_edlib_score_many(q, NULL, 0, NULL, NULL) == RUST_EDLIB_OK);
    CHECK(rust_edlib_align_many(q, NULL, 0, NULL, &r) == RUST_EDLIB_OK && r);
    CHECK(!rust_edlib_results_count(r) && rust_edlib_results_get(r, 0, &h) == RUST_EDLIB_OUT_OF_RANGE);
    rust_edlib_results_free(r);

    CHECK(rust_edlib_options_init(&o, sizeof o) == RUST_EDLIB_OK);
    o.has_cutoff = 1;
    o.cutoff = 1;
    memset(&out, 0xff, sizeof out);
    CHECK(rust_edlib_score_many(q, targets, 4, &o, out.rows) == RUST_EDLIB_OK);
    check_score(out.rows[0], RUST_EDLIB_OK, 1);
    check_score(out.rows[1], RUST_EDLIB_MISS, 0);
    check_score(out.rows[2], RUST_EDLIB_OK, 0);
    check_score(out.rows[3], RUST_EDLIB_OK, 1);
    CHECK(out.guard == UINT64_MAX);
    CHECK(rust_edlib_align_many(q, targets, 4, &o, &r) == RUST_EDLIB_OK && rust_edlib_results_count(r) == 4);
    memset(query, 0, sizeof query);
    memset(first, 0, sizeof first);
    targets[0] = empty;
    borrowed = cigar(r, 0, RUST_EDLIB_STANDARD, "4M");
    stats = path(r, 0, 1, 4, 0, 4, "2=1X1=");
    CHECK(stats.mismatches == 1 && stats.matches == 3);
    CHECK(rust_edlib_results_get(r, 1, &h) == RUST_EDLIB_MISS);
    CHECK(rust_edlib_results_cigar(r, 1, RUST_EDLIB_EXTENDED, &text) == RUST_EDLIB_MISS);
    CHECK(rust_edlib_results_stats(r, 1, &stats) == RUST_EDLIB_MISS);
    path(r, 2, 0, 4, 0, 4, "4=");
    path(r, 3, 1, 4, 0, 5, "2=1D2=");
    cigar(r, 3, RUST_EDLIB_STANDARD, "2M1D2M");
    CHECK(rust_edlib_results_get(r, 4, &h) == RUST_EDLIB_OUT_OF_RANGE);
    CHECK(rust_edlib_results_cigar(r, SIZE_MAX, RUST_EDLIB_EXTENDED, &text) == RUST_EDLIB_OUT_OF_RANGE);
    CHECK(rust_edlib_results_stats(r, 4, &stats) == RUST_EDLIB_OUT_OF_RANGE);
    CHECK(rust_edlib_results_get(r, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_results_cigar(r, 0, RUST_EDLIB_EXTENDED, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_results_stats(r, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_results_cigar(r, 0, UINT32_MAX, &text) == RUST_EDLIB_INVALID_OPTIONS);
    CHECK(!strcmp(borrowed, "4M"));
    rust_edlib_results_free(r);

    targets[3] = invalid;
    r = (void *)&r;
    CHECK(rust_edlib_score_many(q, targets, 4, NULL, out.rows) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_align_many(q, targets, 4, NULL, &r) == RUST_EDLIB_INVALID_ARGUMENT && !r);
    CHECK(rust_edlib_score_many(q, &q, 1, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_align_many(q, NULL, 1, NULL, &r) == RUST_EDLIB_INVALID_ARGUMENT && !r);
    CHECK(rust_edlib_score_many(q, &q, oversized_count, NULL, out.rows) == RUST_EDLIB_OVERFLOW);
    CHECK(rust_edlib_align_many(q, &q, SIZE_MAX, NULL, &r) == RUST_EDLIB_OVERFLOW && !r);
}

static void options(void) {
    struct { rust_edlib_options prefix; uint64_t tail; } storage;
    rust_edlib_options *o = &storage.prefix;
    rust_edlib_bytes q = STR("ACGT"), t = STR("AGGGA");
    rust_edlib_equality eq = { 'A', 'G' };
    rust_edlib_results *r;
    rust_edlib_location loc;
    rust_edlib_score_result row;
    size_t score;
    CHECK(rust_edlib_options_init(NULL, sizeof *o) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_options_init(o, 47) == RUST_EDLIB_INVALID_OPTIONS);
    CHECK(rust_edlib_options_init(o, SIZE_MAX) == RUST_EDLIB_OVERFLOW);
    memset(&storage, 0xff, sizeof storage);
    CHECK(rust_edlib_options_init(o, 48) == RUST_EDLIB_OK);
    CHECK(o->struct_size == 48 && o->mode == RUST_EDLIB_GLOBAL && storage.tail == UINT64_MAX);
    CHECK(!o->has_cutoff && !o->cutoff && !o->has_hint && !o->hint && !o->equalities && !o->equality_count);
    CHECK(rust_edlib_options_init(o, sizeof *o + 4) == RUST_EDLIB_OK);
    CHECK(o->struct_size == sizeof *o && storage.tail == UINT64_MAX);
    CHECK(rust_edlib_options_init(o, sizeof storage) == RUST_EDLIB_OK);
    CHECK(o->struct_size == sizeof *o && storage.tail == UINT64_MAX);
    o->struct_size = (uint32_t)sizeof storage; /* Unknown tail from a newer caller. */
    pair(q, q, o, 0, 0, 4, "4=");
    o->struct_size = 47;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);
    CHECK(rust_edlib_options_init(o, sizeof *o) == RUST_EDLIB_OK);
    o->mode = UINT32_MAX;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);
    o->mode = RUST_EDLIB_GLOBAL;
    o->has_cutoff = 2;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);
    o->has_cutoff = 0;
    o->has_hint = 2;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);

    o->has_hint = 1;
    o->hint = 1; /* An estimate, not an upper bound. */
    CHECK(rust_edlib_score(q, t, o, &score) == RUST_EDLIB_OK && score == 3);
    CHECK(rust_edlib_score_many(q, &t, 1, o, &row) == RUST_EDLIB_OK);
    check_score(row, RUST_EDLIB_OK, 3);
    CHECK(rust_edlib_locate(q, t, o, &loc) == RUST_EDLIB_INVALID_OPTIONS);
    CHECK(rust_edlib_align(q, t, o, &r) == RUST_EDLIB_INVALID_OPTIONS && !r);
    CHECK(rust_edlib_align_all(q, t, o, RUST_EDLIB_DISTANCE, &r) == RUST_EDLIB_INVALID_OPTIONS && !r);
    CHECK(rust_edlib_align_many(q, &t, 1, o, &r) == RUST_EDLIB_INVALID_OPTIONS && !r);
    o->mode = RUST_EDLIB_PREFIX;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);
    o->mode = RUST_EDLIB_GLOBAL;
    o->has_cutoff = 1;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);
    o->has_cutoff = 0;
    o->equalities = &eq;
    o->equality_count = 1;
    rejected(q, t, o, RUST_EDLIB_INVALID_OPTIONS);
    o->has_hint = 0;
    o->equalities = NULL;
    rejected(q, t, o, RUST_EDLIB_INVALID_ARGUMENT);
    o->equalities = &eq;
    o->equality_count = SIZE_MAX;
    rejected(q, t, o, RUST_EDLIB_OVERFLOW);
}

static void validation(void) {
    rust_edlib_bytes a = STR("A");
    rust_edlib_hit h;
    rust_edlib_stats s;
    rust_edlib_string text;
    rust_edlib_results *r = (void *)&r;
    CHECK(!rust_edlib_results_count(NULL));
    CHECK(rust_edlib_results_get(NULL, 0, &h) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_results_stats(NULL, 0, &s) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_results_cigar(NULL, 0, RUST_EDLIB_EXTENDED, &text) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_score(a, a, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_locate(a, a, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_align(a, a, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_align_all(a, a, NULL, UINT32_MAX, &r) == RUST_EDLIB_INVALID_OPTIONS && !r);
    rejected(invalid, a, NULL, RUST_EDLIB_INVALID_ARGUMENT);
    rejected(a, bytes(a.data, SIZE_MAX), NULL, RUST_EDLIB_OVERFLOW);
    rust_edlib_results_free(NULL);
}

int main(void) {
    int i;
    const char *unknown = rust_edlib_status_message(INT32_MAX);
#ifdef RUST_EDLIB_RUNTIME
    exports();
#endif
    CHECK(rust_edlib_abi_version() == RUST_EDLIB_ABI_VERSION);
    CHECK(*rust_edlib_version() && !strcmp(rust_edlib_version(), RUST_EDLIB_SDK_VERSION));
    CHECK(unknown && *unknown);
    for (i = RUST_EDLIB_BUSY; i <= RUST_EDLIB_STOPPED; ++i) {
        const char *message = rust_edlib_status_message(i);
        CHECK(message && *message && strcmp(message, unknown));
    }
    options();
    validation();
    alignments();
    multiword();
    reports();
    batches();
    incremental();
    searches();
    return 0;
}
