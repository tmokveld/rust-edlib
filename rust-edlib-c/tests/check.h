#ifndef RUST_EDLIB_TEST_CHECK_H
#define RUST_EDLIB_TEST_CHECK_H

#include <rust_edlib.h>
#include <stdio.h>
#include <stdlib.h>

#define CHECK(expr) do { \
    if (!(expr)) { \
        fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #expr); \
        abort(); \
    } \
} while (0)

#ifndef __cplusplus
static const rust_edlib_bytes empty = { NULL, 0 };
static const rust_edlib_bytes invalid = { NULL, 1 };
static const size_t oversized_count = PTRDIFF_MAX / sizeof(rust_edlib_bytes) + 1;

static inline rust_edlib_bytes bytes(const void *data, size_t len) {
    rust_edlib_bytes view = { data, len };
    return view;
}
#define STR(s) bytes(s, sizeof(s) - 1)

static inline void check_score(rust_edlib_score_result row, rust_edlib_status status, size_t score) {
    CHECK(row.status == status && row.score == score && !row.reserved);
}

void incremental(void);
void searches(void);
#endif
#endif
