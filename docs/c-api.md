# rust-edlib from C and C++

Use the [C99 header](../rust-edlib-c/include/rust_edlib.h) and a library from the same SDK. You need a C or C++ compiler and the platform runtime, not Rust or Python. The `rust_edlib_` symbols are independent of upstream Edlib's `edlib*` interface. This is not a drop-in replacement for `edlib.h`.

## Install and run

Download `SHA256SUMS` and one `rust-edlib-c-<version>-<target>.tar.gz` from the same [GitHub release](https://github.com/tmokveld/rust-edlib/releases). The version omits the tag's `v`. The archive contains the header, shared library, static archive, linker metadata and three examples. Keep `LICENSE` and `THIRD-PARTY-NOTICES` from `share/licenses/rust_edlib/` with redistributed binaries, including applications that link the SDK statically.

| Platform | Target | Shared runtime to deploy |
| --- | --- | --- |
| Linux x86-64, glibc | `x86_64-unknown-linux-gnu` | `lib/librust_edlib.so.1` |
| Linux ARM64, glibc | `aarch64-unknown-linux-gnu` | `lib/librust_edlib.so.1` |
| macOS Apple silicon | `aarch64-apple-darwin` | `lib/librust_edlib.1.dylib` |
| macOS Intel | `x86_64-apple-darwin` | `lib/librust_edlib.1.dylib` |
| Windows x64, MSVC | `x86_64-pc-windows-msvc` | `bin/rust_edlib_1.dll` |

CI builds both Linux SDKs on Ubuntu 22.04 and tests the extracted archives there. For older glibc systems, build the SDK locally.

On macOS or Linux, substitute your archive name. Keep the symlinks when extracting. For a local build, skip extraction and set `sdk` to your installation prefix.

```sh
archive=rust-edlib-c-0.11.1-aarch64-apple-darwin.tar.gz
grep -F "  $archive" SHA256SUMS | shasum -a 256 -c - && tar -xzf "$archive"
sdk="$PWD/${archive%.tar.gz}"
cc -std=c99 -I"$sdk/include" "$sdk/share/rust_edlib/examples/alignment.c" \
   -L"$sdk/lib" -lrust_edlib -Wl,-rpath,"$sdk/lib" -o alignment
./alignment
```

On Windows, open a Visual Studio x64 Developer PowerShell. Compare the hash to the `SHA256SUMS` entry before extracting:

```powershell
$archive = 'rust-edlib-c-0.11.1-x86_64-pc-windows-msvc.tar.gz'
Get-FileHash $archive -Algorithm SHA256
Select-String -SimpleMatch $archive SHA256SUMS
tar -xzf $archive
$sdk = (Resolve-Path ($archive -replace '\.tar\.gz$','')).Path
cl /std:c11 /I"$sdk\include" "$sdk\share\rust_edlib\examples\alignment.c" "$sdk\lib\rust_edlib.lib"
Copy-Item "$sdk\bin\rust_edlib_1.dll" .
.\alignment.exe
```

[alignment.c](../rust-edlib-c/examples/alignment.c) prints `score=1 target=[2,9) cigar=3=1D3=`. It aligns `ACGTAC` against `TTACGATACGG`. [search.c](../rust-edlib-c/examples/search.c) uses an extra equality and stops after the first two overlapping matches, at exclusive ends 2 and 3. [incremental.c](../rust-edlib-c/examples/incremental.c) scores two continuations of a [growing target](#scoring-a-growing-target).

### Link a project

Pass `-DCMAKE_PREFIX_PATH=/path/to/sdk` to CMake. For a project containing the installed `alignment.c` example:

```cmake
cmake_minimum_required(VERSION 3.20)
project(example LANGUAGES C)
find_package(rust_edlib CONFIG REQUIRED)
add_executable(example alignment.c)
target_link_libraries(example PRIVATE rust_edlib::rust_edlib)
```

Use `rust_edlib::rust_edlib_static` for static linking, including system libraries. The archive is `lib-static/librust_edlib_static.a` on Unix or `lib-static/rust_edlib_1.lib` on Windows. The separate `lib/rust_edlib.lib` on Windows is the DLL import library. Use the dynamic MSVC runtime.

For pkg-config on Unix, use `pkgconf` if the SDK path contains spaces. Classic `pkg-config` 0.29.2 splits those paths. With that version, set `sdk` to the absolute path of a symlink to the SDK whose full path contains no spaces.

```sh
export PKG_CONFIG_PATH="$sdk/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
pkg-config --cflags --libs rust_edlib > shared.rsp
cc -std=c99 "$sdk/share/rust_edlib/examples/search.c" @shared.rsp -Wl,-rpath,"$sdk/lib" -o search
./search
pkg-config --cflags --libs rust_edlib-static > static.rsp
cc -std=c99 "$sdk/share/rust_edlib/examples/alignment.c" @static.rsp -o alignment-static
./alignment-static
```

For deployment, keep the versioned runtime name. Put the DLL beside the executable on Windows. For a `bin` directory next to `lib`, set the executable's run path to `'$ORIGIN/../lib'` on Linux or `'@loader_path/../lib'` on macOS. Relink static applications to update them.

## Choose a result

Each call takes the query first. A `rust_edlib_bytes` value holds a `const uint8_t *` and a `size_t` byte count. Include embedded NULs, exclude any unwanted trailing terminator. `{NULL, 0}` is empty. All ranges are **zero-based, half-open byte offsets** in the original inputs.

| Function | Output on `RUST_EDLIB_OK` |
| --- | --- |
| `rust_edlib_score` | Edit count, no traceback or tie collection |
| `rust_edlib_locate` | Score and one placement, no traceback |
| `rust_edlib_align` | Owned results with one optimal path at index 0 |
| `rust_edlib_align_all` | Owned results in Edlib reporting order, with optional starts and first path |
| `rust_edlib_score_many` | One caller-provided score slot per target |
| `rust_edlib_align_many` | Owned results with one path or miss per target |

Pass `NULL` options for unrestricted global edit distance. Otherwise call `rust_edlib_options_init(&options, sizeof options)` and check its status before setting fields. `mode` is `RUST_EDLIB_GLOBAL`, `RUST_EDLIB_PREFIX`, `RUST_EDLIB_SUFFIX` or `RUST_EDLIB_INFIX`. These compare the whole query against the entire target, a prefix, a suffix or any substring. An empty span can be optimal.

Set `has_cutoff = 1` to apply an **inclusive** `cutoff`, including zero. An excluded optimum returns `RUST_EDLIB_MISS`, distinct from a successful zero distance. `has_hint = 1` supplies a starting estimate for `score` or `score_many` only, in literal global mode without a cutoff. Underestimates never exclude an optimum. Set `equalities` and `equality_count` to borrow an array of `rust_edlib_equality` byte pairs. Identical bytes always match. Pairs are symmetric but do not chain.

### Paths and tied locations

Use `rust_edlib_results_count`, then `rust_edlib_results_get` with a zero-based index. Each lookup takes constant time, even for a report with many tied ends. A returned `rust_edlib_hit` has a `location`, `has_start` and `has_path`. For `align_all`, choose a task:

- `RUST_EDLIB_DISTANCE`: score and **every reported optimal end**. Ignore `target_start` when `has_start` is zero.
- `RUST_EDLIB_LOCATIONS`: also the earliest optimal start for each end.
- `RUST_EDLIB_PATH`: also one optimal path for the first location only.

Ends increase. An empty infix query reports every boundary. For a nonempty target and positive query length divisible by 64, Edlib omits a tied offset zero in prefix and infix reports. This does not change the optimal score or endpoint enumeration. Suffix ties use the longest suffix. With extra equalities, `locate` chooses the longest prefix or first reported infix location. Single paths need not select the same optimum as a report.

For a hit with `has_path`, `rust_edlib_results_cigar` returns a borrowed, NUL-terminated string. Its length excludes the terminator. `RUST_EDLIB_EXTENDED` uses `=` for a match, `X` for a substitution, `I` for a query-only byte and `D` for a target-only byte. `RUST_EDLIB_STANDARD` merges adjacent `=` and `X` into `M`. Free flanks are absent. An empty path gives a non-NULL empty string. Each requested format is cached until `rust_edlib_results_free`.

`rust_edlib_results_stats` counts operations and gap runs. The edit count is the location's score. Identity is matches divided by aligned columns including gaps. Coverage divides each aligned length by the corresponding full input length. A zero denominator gives NaN.

### Batches and prepared searches

`score_many`, `align_many` and `infix_score_many` finish all work before returning. Targets never join. A successful batch retains each index even on a miss. Check each `rust_edlib_score_result.status` or the status of each indexed results call. Empty batches succeed. To bound memory, submit chunks and free each chunk's results before continuing.

`rust_edlib_infix_new` owns a copy of a query of any length and its compiled equality masks. Reuse it with `rust_edlib_infix_score` or `rust_edlib_infix_score_many`. Pass `SIZE_MAX` for unrestricted scoring. `rust_edlib_infix_endpoints` visits every qualifying `(query_index, end, score)` with index zero, including overlaps and nonoptimal scores. The score at an end is the minimum distance to a suffix of `target[0:end]`. End zero qualifies when the cutoff admits the empty span.

`rust_edlib_short_batch_new` prepares one or more equal-width queries of 1–64 bytes. `rust_edlib_short_endpoints` visits all lanes. `rust_edlib_short_query_endpoints` selects one original index. Duplicate queries remain distinct. Ends increase within a lane; lanes can interleave.

Use `rust_edlib_overhang_new` with the same width to discount query bytes extending past target edges. Each edge costs `floor(r * cost)` for `r` bytes, in single precision. Cost must be finite in `[0,1]`. `SIZE_MAX` permits up to `width - 1` bytes per edge; zero disables clipping. Pass the **whole target** to both scans:

- `rust_edlib_overhang_prefix` visits real ends from 1 through `min(target length, width + cutoff)` with left overhangs. Use ordinary endpoints for later real ends.
- `rust_edlib_overhang_suffix` visits only virtual ends `target length + r`, where `r > 0`. It can also discount the left edge. Neither scan reports hits for empty targets.

Visitors run on the calling thread. Return zero to continue or nonzero to stop the whole scan (`RUST_EDLIB_STOPPED`). No hits means `RUST_EDLIB_OK` and no callback. Never throw, use `longjmp`, or free an active handle from a callback. The library retains neither the visitor nor its context.

## Scoring a growing target

Use `rust_edlib_incremental_new` to prepare fixed queries once. Each `rust_edlib_incremental_start` begins with an empty target and a distance equal to each query's length. Append a byte with `rust_edlib_incremental_push` or a chunk with `rust_edlib_incremental_extend`. Scores compare each whole query with the **entire target so far**, using literal byte equality. An exact match can get worse on the next byte.

For example, score `AC` and `ACG` after each byte of `ACG`:

```c
#include <rust_edlib.h>
#include <stdio.h>

int main(void) {
    const uint8_t target[] = {'A', 'C', 'G'};
    const rust_edlib_bytes queries[] = {{target, 2}, {target, 3}};
    rust_edlib_incremental *prepared = NULL;
    rust_edlib_incremental_state *state = NULL;
    rust_edlib_status status = rust_edlib_incremental_new(queries, 2, &prepared);
    if (status == RUST_EDLIB_OK) status = rust_edlib_incremental_start(prepared, &state);
    rust_edlib_incremental_free(prepared);
    for (size_t i = 0; i < sizeof target && status == RUST_EDLIB_OK; ++i) {
        size_t scores[2];
        status = rust_edlib_incremental_push(state, target[i]);
        if (status == RUST_EDLIB_OK) status = rust_edlib_incremental_distances(state, scores, 2);
        if (status == RUST_EDLIB_OK) printf("%zu %zu\n", scores[0], scores[1]);
    }
    rust_edlib_incremental_state_free(state);
    if (status != RUST_EDLIB_OK) fprintf(stderr, "%s\n", rust_edlib_status_message(status));
    return status != RUST_EDLIB_OK;
}
```

This prints `1 2`, `0 1`, then `1 0`. `rust_edlib_incremental_distances` copies scores in input order. Pass exactly one `size_t` per query. The function checks the output size and address range for overflow (`RUST_EDLIB_OVERFLOW`) before comparing the count with the number of queries (`RUST_EDLIB_INVALID_ARGUMENT` on mismatch). Duplicate queries keep separate slots. Empty queries and empty collections are valid: for zero queries, pass `NULL, 0` for both the query array and the score buffer.

Appending and reading scores do not allocate. You can release the input buffers after preparation and free the preparation as soon as you have started the states you need.

To explore another continuation, call `rust_edlib_incremental_clone(source, &branch)`. Each branch advances independently, sharing the compiled queries without keeping the target history. `rust_edlib_incremental_clone_from(destination, source)` replaces an existing state, reusing its storage if it fits. The destination adopts the source's queries and output count, even across preparations. Copying a state onto itself succeeds without changing it. The installed [incremental.c](../rust-edlib-c/examples/incremental.c) demonstrates both operations.

You can start states concurrently and read or clone the same state concurrently. Push, extend and the destination of `clone_from` require exclusive access to that state. A conflicting call returns `RUST_EDLIB_BUSY` without waiting.

## Errors, memory and threads

`rust_edlib_status` is a signed 32-bit integer. Zero means success, positive statuses mean miss or early stop, and negative statuses indicate errors. See the [header](../rust-edlib-c/include/rust_edlib.h) for constants. Use `rust_edlib_status_message` for display. A present hit without a path returns `RUST_EDLIB_NO_PATH` for CIGAR and stats; an excluded batch slot returns `RUST_EDLIB_MISS` for every indexed accessor.

- Keep all input arrays and nested buffers initialized, contiguous, readable and unchanged through return. Counts are elements; buffer sizes must fit `PTRDIFF_MAX` in bytes. NULL is allowed for zero counts. Provide naturally aligned, writable output storage disjoint from all inputs and other outputs. Only read outputs on success; discard the whole batch on error. Fresh handle slots are set to NULL on miss or error.
- Free each owned handle once with the corresponding `*_free` function from the same loaded library. NULL is accepted. Inputs can be freed immediately after construction or alignment. Results and their cached strings remain valid independently of the inputs. Do not free borrowed strings, including version or status strings. Copy a CIGAR if you need it after freeing its results.
- Nulls, alignment, size arithmetic and options are checked. Dangling or forged pointers, incorrect allocation sizes, races and double frees violate the contract. Rust panics are caught; aborts such as fatal allocator failure cannot be recovered as a status.
- Immutable results, short batches and overhangs support concurrent readers. Prepared infix scores can run concurrently. Endpoint scans need exclusive scratch on that query. Conflicting calls, including visitor reentry, return `RUST_EDLIB_BUSY` rather than waiting. Synchronize destruction with every call and borrowed view.
- Parallel batches use Rayon. Set `RAYON_NUM_THREADS` before startup to control worker count. **Keep the shared library loaded until process exit after using parallel batches.** Persistent workers may still execute library code after calls return and all handles are freed. Do not release the last reference with `dlclose` or `FreeLibrary`.

## Compatibility and local builds

`rust_edlib_abi_version()` returns `RUST_EDLIB_ABI_VERSION` (1), independently of the release string from `rust_edlib_version()`. ABI 1 preserves published symbols, calling conventions, record layouts, defaults, ownership rules and loader names for the same platform and runtime. Structures use native alignment, `size_t` for sizes and explicit integer widths for flags. Only options can grow. Initializers accept the caller's size and write a complete supported prefix. Do not overwrite `struct_size`. Future fields start at or beyond the former `sizeof`, preserving alignment; check the initialized size before using an extension. Older libraries ignore unknown tails.

Build natively from the repository root with Rust 1.91.1, CMake 3.22+ and a C/C++ toolchain matching the Rust host. The adapter has its own Cargo workspace and lockfile. The root Rust crate requires neither a C compiler nor binding dependencies.

Both libraries can accelerate multiword global scores and paths, prepared infix scores and endpoints, and short batches including prefix and suffix overhangs. They include NEON on standard little-endian ARM64 targets. On x86-64 they check CPU and OS support for AVX2 and AVX-512F at runtime. The 8- and 16-bit AVX-512 batch kernels also require AVX-512BW. Without BW, short queries can still use wider AVX-512F lanes or AVX2. Other inputs and unsupported CPUs use portable Rust. No ISA-specific compiler flags or ABI changes are required.

```sh
sdk="$PWD/rust-edlib-c/target/sdk"
cmake -S rust-edlib-c -B rust-edlib-c/target/build -DCMAKE_BUILD_TYPE=Release
cmake --build rust-edlib-c/target/build --config Release
cmake --install rust-edlib-c/target/build --config Release --prefix "$sdk"
(cd rust-edlib-c && cargo test --locked --lib)
cmake -S rust-edlib-c/tests -B rust-edlib-c/target/consumers -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_PREFIX_PATH="$sdk"
cmake --build rust-edlib-c/target/consumers --config Release
ctest --test-dir rust-edlib-c/target/consumers -C Release --output-on-failure
```

To check a shared library upgrade, add `-DRUST_EDLIB_BASELINE_PREFIX:PATH=/path/to/older/sdk` when configuring the consumers. CTest links an application against the older SDK and runs it twice, replacing only the shared library for the second run. Use installed SDKs rather than raw Cargo output for versioned loader names, system link flags and relocatable metadata.

`-DRUST_EDLIB_SANITIZE=ON` instruments the C and C++ consumers with AddressSanitizer and UndefinedBehaviorSanitizer under Clang or GCC. The [C ABI workflow](../.github/workflows/c.yml) also runs the Rust FFI tests and builds a separate AddressSanitizer-instrumented SDK on Linux x86-64 and macOS ARM64. The release archives contain the ordinary optimized libraries.
