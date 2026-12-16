#include <rust_edlib.h>
#include <stdio.h>

int main(void) {
    rust_edlib_bytes query = {(const uint8_t *)"ACGTAC", 6};
    rust_edlib_bytes target = {(const uint8_t *)"TTACGATACGG", 11};
    rust_edlib_options options;
    rust_edlib_results *results = NULL;
    rust_edlib_hit hit;
    rust_edlib_string cigar;
    rust_edlib_status status = rust_edlib_options_init(&options, sizeof options);
    if (status != RUST_EDLIB_OK) goto done;
    options.mode = RUST_EDLIB_INFIX;
    options.has_cutoff = 1;
    options.cutoff = 1;
    status = rust_edlib_align(query, target, &options, &results);
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_results_get(results, 0, &hit);
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_results_cigar(results, 0, RUST_EDLIB_EXTENDED, &cigar);
    if (status != RUST_EDLIB_OK) goto done;
    printf("score=%zu target=[%zu,%zu) cigar=%s\n", hit.location.score,
           hit.location.target_start, hit.location.target_end, cigar.data);

done:
    rust_edlib_results_free(results);
    if (status != RUST_EDLIB_OK) fprintf(stderr, "%s\n", rust_edlib_status_message(status));
    return status != RUST_EDLIB_OK;
}
