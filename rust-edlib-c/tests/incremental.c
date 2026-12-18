#include "check.h"

/* All queries and targets are prefixes of the same binary string. Their
 * global distances are the absolute length differences, even past a match. */
static void prefixes(void) {
    const size_t lengths[] = {129, 0, 64, 255, 65, 1, 128, 63, 127, 256, 64};
    enum { count = sizeof lengths / sizeof lengths[0] };
    uint8_t data[256];
    rust_edlib_bytes queries[count];
    size_t scores[count];
    rust_edlib_incremental *prepared;
    rust_edlib_incremental_state *state;
    for (size_t i = 0; i < sizeof data; ++i) data[i] = (uint8_t)i;
    for (size_t i = 0; i < count; ++i) queries[i] = bytes(data, lengths[i]);
    CHECK(rust_edlib_incremental_new(queries, count, &prepared) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_start(prepared, &state) == RUST_EDLIB_OK);
    rust_edlib_incremental_free(prepared);
    for (size_t n = 0; n <= sizeof data; ++n) {
        if (n) CHECK(rust_edlib_incremental_push(state, data[n - 1]) == RUST_EDLIB_OK);
        CHECK(rust_edlib_incremental_distances(state, scores, count) == RUST_EDLIB_OK);
        for (size_t i = 0; i < count; ++i) {
            CHECK(scores[i] == (lengths[i] > n ? lengths[i] - n : n - lengths[i]));
        }
    }
    rust_edlib_incremental_state_free(state);
}

static void scores(const rust_edlib_incremental_state *state, size_t first, size_t second, size_t length) {
    size_t out[4];
    CHECK(rust_edlib_incremental_distances(state, out, 4) == RUST_EDLIB_OK);
    CHECK(out[0] == first && out[1] == second && out[2] == length && out[3] == first);
}

static void branches(void) {
    uint8_t pattern[] = {'A', 0, 255};
    rust_edlib_bytes binary = bytes(pattern, sizeof pattern);
    rust_edlib_bytes queries[] = {binary, STR("A\0B"), empty, binary};
    rust_edlib_incremental *prepared;
    rust_edlib_incremental_state *trunk, *branch, *other;
    CHECK(rust_edlib_incremental_new(queries, 4, &prepared) == RUST_EDLIB_OK);
    pattern[2] = 'B';
    queries[2] = binary;
    CHECK(rust_edlib_incremental_start(prepared, &trunk) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_extend(trunk, STR("A\0")) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_start(prepared, &other) == RUST_EDLIB_OK);
    rust_edlib_incremental_free(prepared);
    scores(other, 3, 3, 0);
    rust_edlib_incremental_state_free(other);
    CHECK(rust_edlib_incremental_clone(trunk, &branch) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_push(trunk, 255) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_push(branch, 'B') == RUST_EDLIB_OK);
    scores(trunk, 0, 1, 3);
    scores(branch, 1, 0, 3);
    CHECK(rust_edlib_incremental_clone_from(branch, trunk) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_clone_from(branch, branch) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_push(branch, '!') == RUST_EDLIB_OK);
    scores(branch, 1, 2, 4);
    scores(trunk, 0, 1, 3);

    /* Replacing a state also replaces its query set and output count. */
    CHECK(rust_edlib_incremental_new(NULL, 0, &prepared) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_start(prepared, &other) == RUST_EDLIB_OK);
    rust_edlib_incremental_free(prepared);
    CHECK(rust_edlib_incremental_push(other, 0) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_distances(other, NULL, 0) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_clone_from(branch, other) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_distances(branch, NULL, 0) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_clone_from(other, trunk) == RUST_EDLIB_OK);
    rust_edlib_incremental_state_free(trunk);
    CHECK(rust_edlib_incremental_extend(other, STR("!")) == RUST_EDLIB_OK);
    scores(other, 1, 2, 4);
    rust_edlib_incremental_state_free(other);
    rust_edlib_incremental_state_free(branch);
}

static void validation(void) {
    rust_edlib_bytes queries[] = {empty, invalid};
    rust_edlib_incremental *prepared = (void *)&prepared;
    rust_edlib_incremental_state *state = (void *)&state, *copy = (void *)&copy;
    size_t out[2];
    CHECK(rust_edlib_incremental_new(queries, 2, &prepared) == RUST_EDLIB_INVALID_ARGUMENT && !prepared);
    CHECK(rust_edlib_incremental_new(NULL, 1, &prepared) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_new(queries, oversized_count, &prepared) == RUST_EDLIB_OVERFLOW);
    CHECK(rust_edlib_incremental_new(NULL, 0, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_start(NULL, &state) == RUST_EDLIB_INVALID_ARGUMENT && !state);
    CHECK(rust_edlib_incremental_new(queries, 1, &prepared) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_start(prepared, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_start(prepared, &state) == RUST_EDLIB_OK);
    rust_edlib_incremental_free(prepared);
    CHECK(rust_edlib_incremental_push(NULL, 0) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_extend(NULL, empty) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_extend(state, invalid) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_extend(state, bytes("!", SIZE_MAX)) == RUST_EDLIB_OVERFLOW);
    CHECK(rust_edlib_incremental_extend(state, empty) == RUST_EDLIB_OK);
    CHECK(rust_edlib_incremental_clone(NULL, &copy) == RUST_EDLIB_INVALID_ARGUMENT && !copy);
    CHECK(rust_edlib_incremental_clone(state, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_clone_from(state, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_clone_from(NULL, state) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_clone_from(NULL, NULL) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_distances(NULL, NULL, 0) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_distances(state, NULL, 1) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_distances(state, NULL, 0) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_distances(state, out, 2) == RUST_EDLIB_INVALID_ARGUMENT);
    CHECK(rust_edlib_incremental_distances(state, out, SIZE_MAX) == RUST_EDLIB_OVERFLOW);
    CHECK(rust_edlib_incremental_distances(state, out, 1) == RUST_EDLIB_OK && out[0] == 0);
    rust_edlib_incremental_state_free(state);
    rust_edlib_incremental_state_free(NULL);
    rust_edlib_incremental_free(NULL);
}

void incremental(void) {
    prefixes();
    branches();
    validation();
}
