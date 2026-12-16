#include <rust_edlib.h>
#include <stdio.h>

static int32_t visit(void *context, size_t index, size_t end, size_t score) {
    size_t *remaining = context;
    printf("query=%zu end=%zu score=%zu\n", index, end, score);
    return --*remaining == 0; /* stop after the requested number of hits */
}

int main(void) {
    rust_edlib_bytes query = {(const uint8_t *)"AA", 2};
    rust_edlib_bytes target = {(const uint8_t *)"AANAA", 5};
    rust_edlib_equality pair = {'A', 'N'};
    rust_edlib_infix *prepared = NULL;
    size_t remaining = 2;
    rust_edlib_status status = rust_edlib_infix_new(query, &pair, 1, &prepared);
    if (status == RUST_EDLIB_OK) {
        status = rust_edlib_infix_endpoints(prepared, target, 0, visit, &remaining);
        rust_edlib_infix_free(prepared);
    }
    if (status == RUST_EDLIB_OK || status == RUST_EDLIB_STOPPED) return 0;
    fprintf(stderr, "%s\n", rust_edlib_status_message(status));
    return 1;
}
