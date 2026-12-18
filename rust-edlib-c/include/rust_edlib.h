#ifndef RUST_EDLIB_H
#define RUST_EDLIB_H

/* rust-edlib ABI 1. C99 or C++, 64-bit platforms, native C calling
 * convention and natural alignment (no packing). Offsets count bytes. */
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RUST_EDLIB_ABI_VERSION 1u

typedef int32_t rust_edlib_status;
#define RUST_EDLIB_OK                0
#define RUST_EDLIB_MISS              1  /* optimum above the inclusive cutoff */
#define RUST_EDLIB_STOPPED           2  /* visitor requested early termination */
#define RUST_EDLIB_INVALID_ARGUMENT (-1)
#define RUST_EDLIB_INVALID_OPTIONS  (-2)
#define RUST_EDLIB_OVERFLOW         (-3) /* dimensions or required storage */
#define RUST_EDLIB_INVALID_PATTERN  (-4) /* invalid short batch or width */
#define RUST_EDLIB_OUT_OF_RANGE     (-5) /* result or query index */
#define RUST_EDLIB_PANIC            (-6) /* caught internal panic */
#define RUST_EDLIB_NO_PATH          (-7) /* path not requested or not this slot */
#define RUST_EDLIB_BUSY             (-8) /* conflicting handle access */

/* ABI major and release version are independent. Strings are static,
 * NUL-terminated and valid while the library is loaded. Do not free them. */
uint32_t rust_edlib_abi_version(void);
const char *rust_edlib_version(void);
const char *rust_edlib_status_message(rust_edlib_status status);

/* All buffers are borrowed for the duration of the call only. Use binary
 * data, including NUL; lengths exclude any unwanted C string terminator.
 * NULL is allowed only for zero-length buffers/arrays or where specified.
 * Counts are elements. Each nonempty buffer must be aligned, initialized,
 * readable, within one allocation and unchanged through return. Provide
 * writable, aligned outputs disjoint from inputs and one another. Pass fresh
 * handle slots; a valid slot is cleared to NULL on error or MISS. Read other
 * outputs only on OK. Release each handle once with its matching free from
 * the same library after all users and borrowed views finish. Free accepts
 * NULL. Never use free() on library data. Results and short batches are
 * immutable and shareable. Parallel batches may start persistent workers:
 * after using them, keep the shared library loaded until process exit. */
typedef struct rust_edlib_bytes {
    const uint8_t *data;
    size_t len;
} rust_edlib_bytes;

typedef struct rust_edlib_equality {
    uint8_t first;
    uint8_t second;
} rust_edlib_equality;

#define RUST_EDLIB_GLOBAL 0u
#define RUST_EDLIB_PREFIX 1u
#define RUST_EDLIB_SUFFIX 2u
#define RUST_EDLIB_INFIX  3u

/* Pass NULL for unrestricted global alignment, or initialize the complete
 * struct with rust_edlib_options_init(&o, sizeof o) before setting fields.
 * Never change struct_size. The initializer writes the largest supported
 * prefix that fits; larger input tails are ignored. Fields added to ABI 1
 * must start beyond previous sizeof, preserving offsets and alignment. */
typedef struct rust_edlib_options {
    uint32_t struct_size;
    uint32_t mode;
    uint32_t has_cutoff; /* 0 or 1; zero is a valid cutoff */
    uint32_t has_hint;   /* 0 or 1; only unrestricted literal global scores */
    size_t cutoff;
    size_t hint;         /* initial estimate, never a hard limit */
    const rust_edlib_equality *equalities; /* symmetric; pairs do not chain */
    size_t equality_count;
} rust_edlib_options;

rust_edlib_status rust_edlib_options_init(rust_edlib_options *options, size_t size);

/* All four modes consume the entire query. Ranges are zero-based, half-open
 * in the original inputs, and can be empty. Suffix ties use the longest span.
 * Other tied placements and paths need not agree across operations. */
typedef struct rust_edlib_location {
    size_t score;
    size_t query_start;
    size_t query_end;
    size_t target_start;
    size_t target_end;
} rust_edlib_location;

typedef struct rust_edlib_results rust_edlib_results;

/* Score and locate do not build paths or collect tied ends. Align returns
 * one owned path at index 0. A cutoff miss returns MISS, not an error. */
rust_edlib_status rust_edlib_score(rust_edlib_bytes query, rust_edlib_bytes target,
                                   const rust_edlib_options *options, size_t *out);
rust_edlib_status rust_edlib_locate(rust_edlib_bytes query, rust_edlib_bytes target,
                                    const rust_edlib_options *options, rust_edlib_location *out);
rust_edlib_status rust_edlib_align(rust_edlib_bytes query, rust_edlib_bytes target,
                                   const rust_edlib_options *options, rust_edlib_results **out);

#define RUST_EDLIB_DISTANCE  0u /* score and all reported exclusive ends */
#define RUST_EDLIB_LOCATIONS 1u /* also the earliest start for each end */
#define RUST_EDLIB_PATH      2u /* also a path for the first location only */

/* Edlib reporting order. On nonempty targets a nonzero whole-word query
 * (length divisible by 64) omits the tied origin in PREFIX and INFIX. */
rust_edlib_status rust_edlib_align_all(rust_edlib_bytes query, rust_edlib_bytes target,
                                       const rust_edlib_options *options, uint32_t task,
                                       rust_edlib_results **out);

typedef struct rust_edlib_score_result {
    size_t score;             /* 0 on MISS */
    rust_edlib_status status; /* OK or MISS */
    uint32_t reserved;        /* 0 */
} rust_edlib_score_result;

/* Independent targets, in order, one slot per input (including misses).
 * Empty batches succeed. The caller supplies count score slots. For paths,
 * results_get returns MISS per excluded target. Discard all slots on error. */
rust_edlib_status rust_edlib_score_many(rust_edlib_bytes query, const rust_edlib_bytes *targets,
                                        size_t count, const rust_edlib_options *options,
                                        rust_edlib_score_result *out);
rust_edlib_status rust_edlib_align_many(rust_edlib_bytes query, const rust_edlib_bytes *targets,
                                        size_t count, const rust_edlib_options *options,
                                        rust_edlib_results **out);

typedef struct rust_edlib_hit {
    rust_edlib_location location; /* ignore target_start if has_start is 0 */
    uint32_t has_start;
    uint32_t has_path;
} rust_edlib_hit;

typedef struct rust_edlib_string {
    const char *data; /* borrowed until results_free, non-NULL even when empty */
    size_t len;       /* excludes trailing NUL */
} rust_edlib_string;

#define RUST_EDLIB_EXTENDED 0u /* = match, X mismatch, I query only, D target only */
#define RUST_EDLIB_STANDARD 1u /* merge adjacent matches and mismatches into M */

typedef struct rust_edlib_stats {
    size_t matches;
    size_t mismatches;
    size_t insertions;
    size_t deletions;
    size_t insertion_runs;
    size_t deletion_runs;
    size_t aligned_columns;
    size_t gap_opens;
    double identity;        /* matches / aligned_columns; NaN if empty */
    double query_coverage;  /* aligned / full query length; NaN if empty */
    double target_coverage; /* aligned / full target length; NaN if empty */
} rust_edlib_stats;

/* Indices start at zero. All indexed accessors return MISS for excluded
 * batch slots. CIGAR and statistics return NO_PATH for present hits without
 * a path. Results own all storage and do not depend on any input. */
size_t rust_edlib_results_count(const rust_edlib_results *results); /* NULL gives 0 */
rust_edlib_status rust_edlib_results_get(const rust_edlib_results *results, size_t index,
                                         rust_edlib_hit *out);
rust_edlib_status rust_edlib_results_cigar(const rust_edlib_results *results, size_t index,
                                           uint32_t format, rust_edlib_string *out);
rust_edlib_status rust_edlib_results_stats(const rust_edlib_results *results, size_t index,
                                           rust_edlib_stats *out);
void rust_edlib_results_free(rust_edlib_results *results);

typedef struct rust_edlib_incremental rust_edlib_incremental;
typedef struct rust_edlib_incremental_state rust_edlib_incremental_state;

/* Compile fixed queries for literal global scores against a growing target.
 * Any lengths, duplicates and count zero are valid. Inputs can be released
 * after new. Starts are independent and share the compiled queries, so the
 * preparation can be freed before its states. Initial scores are the query
 * lengths. Concurrent starts and concurrent readers of a state are allowed.
 * Conflicting state accesses return BUSY rather than waiting. */
rust_edlib_status rust_edlib_incremental_new(const rust_edlib_bytes *queries, size_t count,
                                             rust_edlib_incremental **out);
void rust_edlib_incremental_free(rust_edlib_incremental *prepared);
rust_edlib_status rust_edlib_incremental_start(const rust_edlib_incremental *prepared,
                                               rust_edlib_incremental_state **out);
void rust_edlib_incremental_state_free(rust_edlib_incremental_state *state);

/* Append one byte or a whole chunk. Push, extend and distances do not
 * allocate. Target length overflow leaves the state unchanged. */
rust_edlib_status rust_edlib_incremental_push(rust_edlib_incremental_state *state, uint8_t byte);
rust_edlib_status rust_edlib_incremental_extend(rust_edlib_incremental_state *state,
                                                rust_edlib_bytes bytes);
/* Copy scores against the ENTIRE target so far, in query order. Supply the
 * exact query count. An unrepresentable output size or address range returns
 * OVERFLOW before a count mismatch is checked (INVALID_ARGUMENT). For an
 * empty query collection, NULL with count zero is valid. */
rust_edlib_status rust_edlib_incremental_distances(const rust_edlib_incremental_state *state,
                                                   size_t *out, size_t count);

/* Clone creates an independent branch. Clone_from replaces the destination
 * including its query set and count, reusing storage if it fits. Passing the
 * same state twice succeeds without changing it. */
rust_edlib_status rust_edlib_incremental_clone(const rust_edlib_incremental_state *source,
                                               rust_edlib_incremental_state **out);
rust_edlib_status rust_edlib_incremental_clone_from(rust_edlib_incremental_state *destination,
                                                    const rust_edlib_incremental_state *source);

/* Visitors run synchronously on the caller's thread. Return zero to continue,
 * nonzero to stop the whole scan (STOPPED). No exceptions, longjmp or handle
 * destruction from a visitor. The context may be NULL and is never retained.
 * Each end is exclusive. Ordinary scans include zero when the cutoff admits
 * the empty span. Every qualifying end is visited, not just optimal ones. */
typedef int32_t (*rust_edlib_visitor)(void *context, size_t query_index, size_t end, size_t score);

typedef struct rust_edlib_infix rust_edlib_infix;
/* Owns a copy of the query and compiled masks. Scores can run concurrently;
 * endpoints needs exclusive access to scratch. Conflicting calls return BUSY
 * rather than block. Use SIZE_MAX for an unrestricted score. */
rust_edlib_status rust_edlib_infix_new(rust_edlib_bytes query, const rust_edlib_equality *equalities,
                                       size_t equality_count, rust_edlib_infix **out);
rust_edlib_status rust_edlib_infix_score(const rust_edlib_infix *query, rust_edlib_bytes target,
                                         size_t cutoff, size_t *out);
rust_edlib_status rust_edlib_infix_score_many(const rust_edlib_infix *query,
                                              const rust_edlib_bytes *targets, size_t count,
                                              size_t cutoff, rust_edlib_score_result *out);
rust_edlib_status rust_edlib_infix_endpoints(rust_edlib_infix *query, rust_edlib_bytes target,
                                             size_t cutoff, rust_edlib_visitor visit, void *context);
void rust_edlib_infix_free(rust_edlib_infix *query);

typedef struct rust_edlib_short_batch rust_edlib_short_batch;
typedef struct rust_edlib_overhang rust_edlib_overhang;
/* One or more equal-width queries of 1..64 bytes. Masks are owned. Duplicate
 * queries retain distinct zero-based indices. Ends increase within each query;
 * different lanes can interleave. Pass the entire target to every scan. */
rust_edlib_status rust_edlib_short_batch_new(const rust_edlib_bytes *queries, size_t count,
                                             const rust_edlib_equality *equalities,
                                             size_t equality_count, rust_edlib_short_batch **out);
void rust_edlib_short_batch_free(rust_edlib_short_batch *batch);
rust_edlib_status rust_edlib_short_endpoints(const rust_edlib_short_batch *batch,
                                             rust_edlib_bytes target, size_t cutoff,
                                             rust_edlib_visitor visit, void *context);
rust_edlib_status rust_edlib_short_query_endpoints(const rust_edlib_short_batch *batch, size_t index,
                                                   rust_edlib_bytes target, size_t cutoff,
                                                   rust_edlib_visitor visit, void *context);

/* Prepared edge costs apply only to batches of the same width. Cost must
 * be finite in [0,1]. Each end costs floor(overhang * cost) in float. Use
 * SIZE_MAX for the full width-1 allowance or 0 to disable overhangs.
 * Prefix: real ends 1..min(target.len,width+cutoff), allowing left clipping.
 * Suffix: virtual ends target.len+r for r>0, allowing both edges. Empty
 * targets produce no visits in either operation. */
rust_edlib_status rust_edlib_overhang_new(size_t width, float cost, size_t max_overhang,
                                          rust_edlib_overhang **out);
void rust_edlib_overhang_free(rust_edlib_overhang *edge);
rust_edlib_status rust_edlib_overhang_prefix(const rust_edlib_short_batch *batch,
                                             rust_edlib_bytes target, size_t cutoff,
                                             const rust_edlib_overhang *edge,
                                             rust_edlib_visitor visit, void *context);
rust_edlib_status rust_edlib_overhang_suffix(const rust_edlib_short_batch *batch,
                                             rust_edlib_bytes target, size_t cutoff,
                                             const rust_edlib_overhang *edge,
                                             rust_edlib_visitor visit, void *context);

#ifdef __cplusplus
}
#endif
#endif /* RUST_EDLIB_H */
