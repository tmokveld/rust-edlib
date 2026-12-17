#include "check.h"
#include <math.h>
#include <string.h>

/* Check each lane in order without imposing an order across lanes. */
typedef struct { size_t end, score; } endpoint;
typedef struct { const endpoint *next; size_t left; } lane;
#define LANE(points) { (points), sizeof(points) / sizeof((points)[0]) }

typedef struct { lane lanes[3]; } scan;

static int32_t visit(void *context, size_t index, size_t end, size_t score) {
    scan *s = context;
    lane *l;
    CHECK(index < 3);
    l = &s->lanes[index];
    CHECK(l->left && l->next->end == end && l->next->score == score);
    ++l->next;
    --l->left;
    return 0;
}

static void complete(const scan *s) {
    CHECK(!s->lanes[0].left && !s->lanes[1].left && !s->lanes[2].left);
}

static int32_t stop(void *context, size_t index, size_t end, size_t score) {
    size_t *calls = context;
    CHECK(index < 3 && end > 0 && score == 0);
    if (calls) ++*calls;
    return -1;
}

static int32_t reenter(void *context, size_t index, size_t end, size_t score) {
    rust_edlib_infix *q = context;
    rust_edlib_bytes t = STR("\0\0");
    rust_edlib_score_result row;
    size_t value;
    CHECK(index == 0 && end == 2 && score == 0);
    CHECK(rust_edlib_infix_score(q, t, SIZE_MAX, &value) == RUST_EDLIB_BUSY);
    CHECK(rust_edlib_infix_score_many(q, &t, 1, 0, &row) == RUST_EDLIB_BUSY);
    CHECK(rust_edlib_infix_endpoints(q, t, 0, stop, NULL) == RUST_EDLIB_BUSY);
    return 1;
}

static void infix(void) {
    const endpoint overlapping[] = { { 1, 1 }, { 2, 0 }, { 3, 0 }, { 4, 1 } };
    const endpoint origin[] = { { 0, 2 } };
    const endpoint boundaries[] = { { 0, 0 }, { 1, 0 }, { 2, 0 } };
    scan all = { { LANE(overlapping) } }, zero = { { LANE(origin) } }, every = { { LANE(boundaries) } };
    uint8_t pattern[] = { 0, 0 };
    rust_edlib_equality pairs[] = { { 255, 0 }, { 255, 128 } };
    rust_edlib_bytes target = STR("\xff\xff\xff\x80");
    rust_edlib_bytes targets[] = { target, empty, STR("\xff\x80"), target };
    rust_edlib_score_result rows[4];
    rust_edlib_infix *q;
    size_t score;
    CHECK(rust_edlib_infix_new(bytes(pattern, sizeof pattern), pairs, 2, &q) == RUST_EDLIB_OK);
    memset(pattern, 'x', sizeof pattern);
    memset(pairs, 0, sizeof pairs);
    CHECK(rust_edlib_infix_score(q, STR("\x80\x80"), 1, &score) == RUST_EDLIB_MISS);
    CHECK(rust_edlib_infix_score(q, STR("\x80\x80"), SIZE_MAX, &score) == RUST_EDLIB_OK && score == 2);
    CHECK(rust_edlib_infix_score_many(q, NULL, 0, 0, NULL) == RUST_EDLIB_OK);
    memset(rows, 0xff, sizeof rows);
    CHECK(rust_edlib_infix_score_many(q, targets, 4, 1, rows) == RUST_EDLIB_OK);
    check_score(rows[0], RUST_EDLIB_OK, 0);
    check_score(rows[1], RUST_EDLIB_MISS, 0);
    check_score(rows[2], RUST_EDLIB_OK, 1);
    check_score(rows[3], RUST_EDLIB_OK, 0);

    CHECK(rust_edlib_infix_endpoints(q, target, 0, reenter, q) == RUST_EDLIB_STOPPED);
    CHECK(rust_edlib_infix_score(q, target, 0, &score) == RUST_EDLIB_OK && score == 0);
    CHECK(rust_edlib_infix_endpoints(q, target, 1, visit, &all) == RUST_EDLIB_OK);
    complete(&all); /* Both overlapping exact matches and worse scores on either side. */
    CHECK(rust_edlib_infix_endpoints(q, empty, 2, visit, &zero) == RUST_EDLIB_OK);
    complete(&zero);
    CHECK(rust_edlib_infix_endpoints(q, target, 0, stop, NULL) == RUST_EDLIB_STOPPED);
    CHECK(rust_edlib_infix_endpoints(q, target, 0, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_infix_endpoints(q, invalid, 0, stop, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_infix_score(q, target, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    targets[3] = invalid;
    CHECK(rust_edlib_infix_score_many(q, targets, 4, 0, rows) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_infix_score_many(q, &target, oversized_count, 0, rows) == RUST_EDLIB_OVERFLOW);
    rust_edlib_infix_free(q);

    CHECK(rust_edlib_infix_new(empty, NULL, 0, &q) == RUST_EDLIB_OK);
    CHECK(rust_edlib_infix_endpoints(q, STR("A\0"), 0, visit, &every) == RUST_EDLIB_OK);
    complete(&every);
    rust_edlib_infix_free(q);
}

static void short_queries(void) {
    const endpoint forward[] = { { 2, 0 }, { 4, 0 } }, reverse[] = { { 3, 0 }, { 5, 0 } };
    const endpoint origin[] = { { 0, 2 } };
    scan all = { { LANE(forward), LANE(reverse), LANE(forward) } };
    scan single = { { { NULL, 0 }, { NULL, 0 }, LANE(forward) } };
    scan origins = { { LANE(origin), LANE(origin), LANE(origin) } };
    uint8_t pattern[] = "AC";
    rust_edlib_bytes queries[] = { STR(pattern), STR("CA"), STR(pattern) };
    rust_edlib_bytes target = STR("A\0A\0AG");
    rust_edlib_equality pairs[] = { { 'C', 0 }, { 0, 'G' } };
    rust_edlib_short_batch *batch;
    size_t calls = 0;
    CHECK(rust_edlib_short_batch_new(queries, 3, pairs, 2, &batch) == RUST_EDLIB_OK);
    memset(pattern, 0, sizeof pattern);
    memset(pairs, 0, sizeof pairs);
    queries[1] = empty;
    CHECK(rust_edlib_short_endpoints(batch, target, 0, stop, &calls) == RUST_EDLIB_STOPPED && calls == 1);
    CHECK(rust_edlib_short_endpoints(batch, target, 0, visit, &all) == RUST_EDLIB_OK);
    complete(&all);
    CHECK(rust_edlib_short_endpoints(batch, empty, SIZE_MAX, visit, &origins) == RUST_EDLIB_OK);
    complete(&origins);
    calls = 0;
    CHECK(rust_edlib_short_query_endpoints(batch, 2, target, 0, stop, &calls) == RUST_EDLIB_STOPPED && calls == 1);
    CHECK(rust_edlib_short_query_endpoints(batch, 2, target, 0, visit, &single) == RUST_EDLIB_OK);
    complete(&single);
    CHECK(rust_edlib_short_query_endpoints(batch, 3, target, 0, stop, NULL) == RUST_EDLIB_OUT_OF_RANGE);
    CHECK(rust_edlib_short_endpoints(batch, target, 0, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_short_query_endpoints(batch, 0, target, 0, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_short_endpoints(batch, invalid, 0, stop, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    rust_edlib_short_batch_free(batch);
}

typedef struct {
    size_t count, first, last, full, stop_after, calls, seen[65];
} group_scan;

static int32_t visit_group(void *context, size_t index, size_t end, size_t score) {
    group_scan *s = context;
    CHECK(index < s->count);
    CHECK(end == s->first + s->seen[index] && end <= s->last);
    /* One missing byte can delete the mismatch. Once the query fits,
     * only lanes with an interior B still cost one edit. */
    CHECK(score == (size_t)(end < s->full || index % 7 == 3));
    ++s->seen[index];
    return ++s->calls == s->stop_after;
}

static void packed_queries(size_t count, size_t width) {
    uint8_t match[64], changed[64], text[65];
    rust_edlib_bytes queries[65], target = bytes(text, width + 1);
    const rust_edlib_equality pairs[] = { { 'A', 255 }, { 255, 'B' } };
    rust_edlib_short_batch *batch;
    rust_edlib_overhang *edge;
    enum { ORDINARY, PREFIX, SUFFIX };
    const size_t first[] = { width - 1, width - 2, width + 2 };
    size_t i, role, trial;
    memset(text, 'A', sizeof text);
    memset(match, 255, sizeof match);
    memcpy(changed, match, width);
    changed[width / 2] = 'B';
    /* Adjacent groups differ, and the lone tail duplicates lane zero. */
    for (i = 0; i < count; ++i) queries[i] = bytes(i % 7 == 3 ? changed : match, width);
    CHECK(rust_edlib_short_batch_new(queries, count, pairs, 2, &batch) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_new(width, 0.5f, 1, &edge) == RUST_EDLIB_OK);

    for (role = ORDINARY; role <= SUFFIX; ++role) {
        size_t last = target.len + (role == SUFFIX);
        size_t total = count * (last - first[role] + 1);
        /* Cancel one callback short of completion, then restart the same handle. */
        for (trial = 0; trial < 2; ++trial) {
            group_scan s = { count, first[role], last, width - (role == PREFIX),
                             trial ? 0 : total - 1, 0, { 0 } };
            rust_edlib_status status;
            if (role == ORDINARY)
                status = rust_edlib_short_endpoints(batch, target, 1, visit_group, &s);
            else if (role == PREFIX)
                status = rust_edlib_overhang_prefix(batch, target, 1, edge, visit_group, &s);
            else
                status = rust_edlib_overhang_suffix(batch, target, 1, edge, visit_group, &s);
            CHECK(status == (trial ? RUST_EDLIB_OK : RUST_EDLIB_STOPPED));
            CHECK(s.calls == (trial ? total : s.stop_after));
        }
    }
    rust_edlib_overhang_free(edge);
    rust_edlib_short_batch_free(batch);
}

static void overhangs(void) {
    const endpoint third[] = { { 3, 0 } }, rounded[] = { { 1, 7 } };
    scan prefix = { { LANE(third), LANE(third) } }, suffix = { { LANE(third), LANE(third) } };
    scan cost = { { LANE(rounded) } };
    rust_edlib_bytes queries[] = { STR("ACGT"), STR("ACGT") }, longer = STR("..........A");
    rust_edlib_bytes left = STR("CGTACGT"), both = STR("CG");
    rust_edlib_short_batch *batch;
    rust_edlib_overhang *edge;
    size_t calls = 0;
    CHECK(rust_edlib_short_batch_new(queries, 2, NULL, 0, &batch) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_new(4, 0.5f, SIZE_MAX, &edge) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_prefix(batch, left, 0, edge, stop, &calls) == RUST_EDLIB_STOPPED && calls == 1);
    calls = 0;
    CHECK(rust_edlib_overhang_suffix(batch, both, 0, edge, stop, &calls) == RUST_EDLIB_STOPPED && calls == 1);
    CHECK(rust_edlib_overhang_prefix(batch, left, 0, edge, visit, &prefix) == RUST_EDLIB_OK);
    complete(&prefix); /* Real end 3 only: the second match exceeds width + cutoff. */
    CHECK(rust_edlib_overhang_suffix(batch, both, 0, edge, visit, &suffix) == RUST_EDLIB_OK);
    complete(&suffix); /* Virtual end 3: one clipped byte on each side, rounded separately. */
    CHECK(rust_edlib_overhang_prefix(batch, empty, SIZE_MAX, edge, stop, NULL) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_suffix(batch, empty, SIZE_MAX, edge, stop, NULL) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_prefix(batch, left, 0, edge, NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_overhang_suffix(batch, both, 0, NULL, stop, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    rust_edlib_overhang_free(edge);
    CHECK(rust_edlib_overhang_new(4, 0.0f, 0, &edge) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_prefix(batch, left, 0, edge, stop, NULL) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_suffix(batch, both, SIZE_MAX, edge, stop, NULL) == RUST_EDLIB_OK);
    rust_edlib_overhang_free(edge);

    CHECK(rust_edlib_overhang_new(11, 0.7f, SIZE_MAX, &edge) == RUST_EDLIB_OK);
    CHECK(rust_edlib_overhang_prefix(batch, left, 0, edge, stop, NULL) == RUST_EDLIB_INVALID_PATTERN);
    CHECK(rust_edlib_overhang_suffix(batch, both, 0, edge, stop, NULL) == RUST_EDLIB_INVALID_PATTERN);
    rust_edlib_short_batch_free(batch);
    CHECK(rust_edlib_short_batch_new(&longer, 1, NULL, 0, &batch) == RUST_EDLIB_OK);
    /* 10 * 0.7f rounds to 7 in float, but would floor to 6 if widened first. */
    CHECK(rust_edlib_overhang_prefix(batch, STR("A"), 7, edge, visit, &cost) == RUST_EDLIB_OK);
    complete(&cost);
    rust_edlib_overhang_free(edge);
    rust_edlib_short_batch_free(batch);
}

static void bad_batch(const rust_edlib_bytes *queries, size_t count, rust_edlib_status status) {
    rust_edlib_short_batch *batch = (void *)&batch;
    CHECK(rust_edlib_short_batch_new(queries, count, NULL, 0, &batch) == status && !batch);
}

static void validation(void) {
    uint8_t long_query[65] = { 0 };
    rust_edlib_bytes unequal[] = { STR("A"), STR("AC") }, wide = bytes(long_query, sizeof long_query);
    rust_edlib_infix *q = (void *)&q;
    rust_edlib_short_batch *batch;
    rust_edlib_overhang *edge;
    const float invalid_costs[] = { -0.1f, 1.1f, NAN, INFINITY };
    size_t i, score;
    CHECK(rust_edlib_infix_new(invalid, NULL, 0, &q) == RUST_EDLIB_INVALID_ARGUMENT && !q);
    CHECK(rust_edlib_infix_new(empty, NULL, 1, &q) == RUST_EDLIB_INVALID_ARGUMENT && !q);
    CHECK(rust_edlib_infix_new(empty, NULL, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_infix_score(NULL, empty, 0, &score) == RUST_EDLIB_INVALID_ARGUMENT);
    bad_batch(NULL, 0, RUST_EDLIB_INVALID_PATTERN);
    bad_batch(&empty, 1, RUST_EDLIB_INVALID_PATTERN);
    bad_batch(&wide, 1, RUST_EDLIB_INVALID_PATTERN);
    bad_batch(unequal, 2, RUST_EDLIB_INVALID_PATTERN);
    bad_batch(NULL, 1, RUST_EDLIB_INVALID_ARGUMENT);
    bad_batch(&invalid, 1, RUST_EDLIB_INVALID_ARGUMENT);
    bad_batch(unequal, oversized_count, RUST_EDLIB_OVERFLOW);
    CHECK(rust_edlib_short_batch_new(unequal, 1, NULL, 1, &batch) == RUST_EDLIB_INVALID_ARGUMENT && !batch);
    CHECK(rust_edlib_short_batch_new(unequal, 1, NULL, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_short_endpoints(NULL, empty, 0, stop, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_overhang_new(0, 0.0f, 0, &edge) == RUST_EDLIB_INVALID_PATTERN && !edge);
    CHECK(rust_edlib_overhang_new(65, 1.0f, 0, &edge) == RUST_EDLIB_INVALID_PATTERN && !edge);
    CHECK(rust_edlib_overhang_new(1, 1.0f, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    for (i = 0; i < sizeof invalid_costs / sizeof invalid_costs[0]; ++i) {
        edge = (void *)&edge;
        CHECK(rust_edlib_overhang_new(4, invalid_costs[i], 1, &edge) == RUST_EDLIB_INVALID_OPTIONS && !edge);
    }
    rust_edlib_overhang_free(NULL);
    rust_edlib_short_batch_free(NULL);
    rust_edlib_infix_free(NULL);
}

void searches(void) {
    infix();
    short_queries();
    packed_queries(65, 8);
    packed_queries(33, 16);
    packed_queries(17, 32);
    packed_queries(9, 64);
    overhangs();
    validation();
}
