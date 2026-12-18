#define _POSIX_C_SOURCE 200809L
#include <rust_edlib.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define OK(call) do { if ((call) != RUST_EDLIB_OK) abort(); } while (0)

enum { TARGET = 2048, CHUNK = 256, QUERIES = 8 };
static uint8_t raw[2 * TARGET + 16384];
static rust_edlib_incremental *prepared;
static rust_edlib_incremental_state *empty, *state;
static size_t count;
static int check;

static size_t scores(const rust_edlib_incremental_state *s) {
    size_t out[QUERIES], total = 0;
    OK(rust_edlib_incremental_distances(s, out, count));
    for (size_t i = 0; i < count; ++i) {
        if (check) printf("%zu\n", out[i]);
        total += out[i];
    }
    return total;
}

static size_t push(void) {
    OK(rust_edlib_incremental_clone_from(state, empty));
    for (size_t i = 0; i < TARGET; ++i) OK(rust_edlib_incremental_push(state, raw[i]));
    return scores(state);
}

static size_t extend(void) {
    OK(rust_edlib_incremental_clone_from(state, empty));
    OK(rust_edlib_incremental_extend(state, ((rust_edlib_bytes){raw, TARGET})));
    return scores(state);
}

static size_t branch(void) {
    rust_edlib_incremental_state *trunk, *fork;
    OK(rust_edlib_incremental_start(prepared, &trunk));
    OK(rust_edlib_incremental_clone(trunk, &fork));
    size_t total = 0;
    for (size_t i = 0; i < TARGET; i += CHUNK) {
        rust_edlib_bytes regular = {raw + i, CHUNK}, variant = {raw + TARGET + i, CHUNK};
        OK(rust_edlib_incremental_clone_from(fork, trunk));
        OK(rust_edlib_incremental_extend(fork, variant));
        OK(rust_edlib_incremental_extend(trunk, regular));
        total += scores(fork);
        total += scores(trunk);
    }
    rust_edlib_incremental_state_free(fork);
    rust_edlib_incremental_state_free(trunk);
    return total;
}

static int64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void measure(const char *mode, size_t (*run)(void)) {
    size_t expected = run();
    if (check) return;
    size_t n = count == 1 ? 200 : 50, total = 0;
    int64_t start = now();
    for (size_t i = 0; i < n; ++i) total += run();
    double ns = (now() - start) / (double)n;
    if (total != n * expected) abort();
    printf("%zu\t%s\t%zu\t%.1f\n", count, mode, expected, ns);
}

int main(int argc, char **argv) {
    check = argc == 2 && !strcmp(argv[1], "check");
    FILE *fp = fopen("fixture.bin", "rb");
    if (!fp || fread(raw, 1, sizeof raw, fp) != sizeof raw || fgetc(fp) != EOF) abort();
    fclose(fp);
    rust_edlib_bytes queries[QUERIES] = {{raw, 16}};
    for (count = 1; count <= QUERIES; count *= QUERIES) {
        if (count == QUERIES) {
            size_t pos = 2 * TARGET;
            for (size_t i = 0; i < count; ++i) {
                queries[i] = (rust_edlib_bytes){raw + pos, 1152 + 256 * i};
                pos += queries[i].len;
            }
        }
        OK(rust_edlib_incremental_new(queries, count, &prepared));
        OK(rust_edlib_incremental_start(prepared, &empty));
        OK(rust_edlib_incremental_clone(empty, &state));
        measure("push", push);
        measure("extend", extend);
        measure("branch", branch);
        rust_edlib_incremental_state_free(state);
        rust_edlib_incremental_state_free(empty);
        rust_edlib_incremental_free(prepared);
    }
    return 0;
}
