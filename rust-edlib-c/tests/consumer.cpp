#include "check.h"
#include <atomic>
#include <cstring>
#include <string>
#include <thread>
#include <type_traits>

// Check the installed declarations before redeclaring them with C linkage.
#define V1(result, name, args) \
    static_assert(std::is_same_v<decltype(&name), result (*) args>, #name); \
    extern "C" result name args;
#include "v1.inc"
#undef V1

struct rust_edlib_results;
struct rust_edlib_incremental;
struct rust_edlib_incremental_state;
struct rust_edlib_infix;
struct rust_edlib_short_batch;
struct rust_edlib_overhang;
static_assert(sizeof(size_t) == 8 && sizeof(float) == 4 && sizeof(double) == 8);
static_assert(std::is_same_v<rust_edlib_status, int32_t>);
static_assert(std::is_same_v<rust_edlib_visitor, int32_t (*)(void *, size_t, size_t, size_t)>);
#define CONSTANT(name, value) static_assert(RUST_EDLIB_##name == (value) && \
    std::is_same_v<decltype(RUST_EDLIB_##name), decltype(value)>, #name)
CONSTANT(ABI_VERSION, 1u);
CONSTANT(OK, 0);
CONSTANT(MISS, 1);
CONSTANT(STOPPED, 2);
CONSTANT(INVALID_ARGUMENT, -1);
CONSTANT(INVALID_OPTIONS, -2);
CONSTANT(OVERFLOW, -3);
CONSTANT(INVALID_PATTERN, -4);
CONSTANT(OUT_OF_RANGE, -5);
CONSTANT(PANIC, -6);
CONSTANT(NO_PATH, -7);
CONSTANT(BUSY, -8);
CONSTANT(GLOBAL, 0u);
CONSTANT(PREFIX, 1u);
CONSTANT(SUFFIX, 2u);
CONSTANT(INFIX, 3u);
CONSTANT(DISTANCE, 0u);
CONSTANT(LOCATIONS, 1u);
CONSTANT(PATH, 2u);
CONSTANT(EXTENDED, 0u);
CONSTANT(STANDARD, 1u);
#undef CONSTANT

// Only the size-tagged options record may grow, and only at its tail.
#define LAYOUT(type, size, alignment) static_assert(sizeof(type) size && alignof(type) == alignment && \
    std::is_standard_layout_v<type> && std::is_trivially_copyable_v<type>, #type)
#define FIELD(type, member, offset, kind) static_assert(offsetof(type, member) == offset && \
    std::is_same_v<decltype(type::member), kind>, #type "." #member)
LAYOUT(rust_edlib_bytes, == 16, 8);
FIELD(rust_edlib_bytes, data, 0, const uint8_t *);
FIELD(rust_edlib_bytes, len, 8, size_t);
LAYOUT(rust_edlib_equality, == 2, 1);
FIELD(rust_edlib_equality, first, 0, uint8_t);
FIELD(rust_edlib_equality, second, 1, uint8_t);
LAYOUT(rust_edlib_options, >= 48, 8);
FIELD(rust_edlib_options, struct_size, 0, uint32_t);
FIELD(rust_edlib_options, mode, 4, uint32_t);
FIELD(rust_edlib_options, has_cutoff, 8, uint32_t);
FIELD(rust_edlib_options, has_hint, 12, uint32_t);
FIELD(rust_edlib_options, cutoff, 16, size_t);
FIELD(rust_edlib_options, hint, 24, size_t);
FIELD(rust_edlib_options, equalities, 32, const rust_edlib_equality *);
FIELD(rust_edlib_options, equality_count, 40, size_t);
LAYOUT(rust_edlib_location, == 40, 8);
FIELD(rust_edlib_location, score, 0, size_t);
FIELD(rust_edlib_location, query_start, 8, size_t);
FIELD(rust_edlib_location, query_end, 16, size_t);
FIELD(rust_edlib_location, target_start, 24, size_t);
FIELD(rust_edlib_location, target_end, 32, size_t);
LAYOUT(rust_edlib_score_result, == 16, 8);
FIELD(rust_edlib_score_result, score, 0, size_t);
FIELD(rust_edlib_score_result, status, 8, rust_edlib_status);
FIELD(rust_edlib_score_result, reserved, 12, uint32_t);
LAYOUT(rust_edlib_hit, == 48, 8);
FIELD(rust_edlib_hit, location, 0, rust_edlib_location);
FIELD(rust_edlib_hit, has_start, 40, uint32_t);
FIELD(rust_edlib_hit, has_path, 44, uint32_t);
LAYOUT(rust_edlib_string, == 16, 8);
FIELD(rust_edlib_string, data, 0, const char *);
FIELD(rust_edlib_string, len, 8, size_t);
LAYOUT(rust_edlib_stats, == 88, 8);
FIELD(rust_edlib_stats, matches, 0, size_t);
FIELD(rust_edlib_stats, mismatches, 8, size_t);
FIELD(rust_edlib_stats, insertions, 16, size_t);
FIELD(rust_edlib_stats, deletions, 24, size_t);
FIELD(rust_edlib_stats, insertion_runs, 32, size_t);
FIELD(rust_edlib_stats, deletion_runs, 40, size_t);
FIELD(rust_edlib_stats, aligned_columns, 48, size_t);
FIELD(rust_edlib_stats, gap_opens, 56, size_t);
FIELD(rust_edlib_stats, identity, 64, double);
FIELD(rust_edlib_stats, query_coverage, 72, double);
FIELD(rust_edlib_stats, target_coverage, 80, double);
#undef FIELD
#undef LAYOUT

static rust_edlib_bytes bytes(const std::string &s) {
    return {reinterpret_cast<const uint8_t *>(s.data()), s.size()};
}

struct Scan {
    std::thread::id caller;
    size_t first, count;
    size_t hits[17]{};
};

extern "C" int32_t visit(void *context, size_t index, size_t end, size_t score) {
    auto &scan = *static_cast<Scan *>(context);
    CHECK(scan.caller == std::this_thread::get_id());
    CHECK(index < scan.count && end == scan.first + scan.hits[index] && score == 0);
    ++scan.hits[index];
    return 0;
}

int main() {
    rust_edlib_infix *query;
    struct Batch {
        size_t count, width;
        rust_edlib_short_batch *handle = nullptr;
    } batches[] = {{1, 64}, {17, 32}, {9, 64}};
    rust_edlib_results *result;
    rust_edlib_incremental_state *prefix;
    {
        const std::string word(64, 'q');
        const auto pattern = bytes(word);
        rust_edlib_incremental *prepared;
        CHECK(rust_edlib_incremental_new(&pattern, 1, &prepared) == RUST_EDLIB_OK);
        CHECK(rust_edlib_incremental_start(prepared, &prefix) == RUST_EDLIB_OK);
        rust_edlib_incremental_free(prepared);
        CHECK(rust_edlib_incremental_extend(prefix, {pattern.data, pattern.len - 1}) == RUST_EDLIB_OK);
        for (auto &batch : batches) {
            rust_edlib_bytes patterns[17];
            for (size_t j = 0; j < batch.count; ++j) patterns[j] = {bytes(word).data, batch.width};
            CHECK(rust_edlib_short_batch_new(patterns, batch.count, nullptr, 0, &batch.handle) == RUST_EDLIB_OK);
        }
        CHECK(rust_edlib_infix_new(bytes(word + '\0'), nullptr, 0, &query) == RUST_EDLIB_OK);
        CHECK(rust_edlib_align(bytes(word + '\0'), bytes(word + '!'), nullptr, &result) == RUST_EDLIB_OK);
    } // Destroy the inputs before any reads or callbacks.

    constexpr unsigned workers = 4;
    std::atomic<unsigned> ready{0};
    std::thread threads[workers];
    for (unsigned i = 0; i < workers; ++i) {
        threads[i] = std::thread([&, i] {
            const std::string text = std::string(i, '!') + std::string(64, 'q') + (i % 2 ? '!' : '\0');
            const rust_edlib_bytes target = bytes(text);
            ++ready;
            while (ready.load() < workers) std::this_thread::yield();
            rust_edlib_incremental_state *branch;
            CHECK(rust_edlib_incremental_clone(prefix, &branch) == RUST_EDLIB_OK);
            for (unsigned k = 0; k < 32; ++k) {
                rust_edlib_hit hit;
                rust_edlib_string cigar;
                rust_edlib_stats stats;
                const bool standard = (k + i) % 2 != 0;
                const auto format = standard ? RUST_EDLIB_STANDARD : RUST_EDLIB_EXTENDED;
                CHECK(rust_edlib_results_get(result, 0, &hit) == RUST_EDLIB_OK && hit.location.score == 1);
                CHECK(rust_edlib_results_cigar(result, 0, format, &cigar) == RUST_EDLIB_OK);
                CHECK(rust_edlib_results_stats(result, 0, &stats) == RUST_EDLIB_OK);
                CHECK(stats.matches == 64 && stats.mismatches == 1);

                size_t score;
                CHECK(rust_edlib_incremental_distances(prefix, &score, 1) == RUST_EDLIB_OK && score == 1);
                if (k) CHECK(rust_edlib_incremental_clone_from(branch, prefix) == RUST_EDLIB_OK);
                CHECK(rust_edlib_incremental_push(branch, i % 2 ? '!' : 'q') == RUST_EDLIB_OK);
                CHECK(rust_edlib_incremental_distances(branch, &score, 1) == RUST_EDLIB_OK && score == i % 2);
                CHECK(rust_edlib_infix_score(query, target, SIZE_MAX, &score) == RUST_EDLIB_OK && score == i % 2);
                for (const auto &batch : batches) {
                    Scan scan{std::this_thread::get_id(), i + batch.width, batch.count};
                    CHECK(rust_edlib_short_endpoints(batch.handle, target, 0, visit, &scan) == RUST_EDLIB_OK);
                    for (size_t j = 0; j < batch.count; ++j) CHECK(scan.hits[j] == 65 - batch.width);
                }
                CHECK(cigar.data && !std::strcmp(cigar.data, standard ? "65M" : "64=1X"));
            }
            rust_edlib_incremental_state_free(branch);
        });
    }
    for (auto &thread : threads) thread.join();
    rust_edlib_incremental_state_free(prefix);
    rust_edlib_results_free(result);
    for (const auto &batch : batches) rust_edlib_short_batch_free(batch.handle);
    rust_edlib_infix_free(query);
}
