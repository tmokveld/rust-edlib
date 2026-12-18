#include <rust_edlib.h>
#include <stdio.h>

static rust_edlib_status show(const char *target, const rust_edlib_incremental_state *state) {
    size_t scores[3];
    rust_edlib_status status = rust_edlib_incremental_distances(state, scores, 3);
    if (status == RUST_EDLIB_OK) {
        printf("%s: %zu %zu %zu\n", target, scores[0], scores[1], scores[2]);
    }
    return status;
}

int main(void) {
    const rust_edlib_bytes queries[] = {
        {(const uint8_t *)"ACGT", 4}, {(const uint8_t *)"ACCT", 4}, {(const uint8_t *)"ACGTA", 5}
    };
    const rust_edlib_bytes prefix = {(const uint8_t *)"AC", 2};
    const rust_edlib_bytes suffix = {(const uint8_t *)"TA", 2};
    rust_edlib_incremental *prepared = NULL;
    rust_edlib_incremental_state *trunk = NULL, *branch = NULL;
    rust_edlib_status status = rust_edlib_incremental_new(queries, 3, &prepared);
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_start(prepared, &trunk);
    rust_edlib_incremental_free(prepared); /* The state keeps the queries alive. */
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_extend(trunk, prefix);
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_clone(trunk, &branch);
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_push(trunk, 'G');
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_push(branch, 'C');
    if (status != RUST_EDLIB_OK) goto done;
    status = show("ACG", trunk);
    if (status != RUST_EDLIB_OK) goto done;
    status = show("ACC", branch);
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_clone_from(branch, trunk); /* Reuse branch storage. */
    if (status != RUST_EDLIB_OK) goto done;
    status = rust_edlib_incremental_extend(branch, suffix);
    if (status != RUST_EDLIB_OK) goto done;
    status = show("ACGTA", branch);

done:
    rust_edlib_incremental_state_free(branch);
    rust_edlib_incremental_state_free(trunk);
    if (status != RUST_EDLIB_OK) fprintf(stderr, "%s\n", rust_edlib_status_message(status));
    return status != RUST_EDLIB_OK;
}
