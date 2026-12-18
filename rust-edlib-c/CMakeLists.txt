cmake_minimum_required(VERSION 3.20)
project(rust_edlib LANGUAGES C)

find_program(CARGO cargo REQUIRED)
find_program(RUSTC rustc REQUIRED)
execute_process(COMMAND "${RUSTC}" --print host-tuple
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    OUTPUT_VARIABLE host OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
if(CMAKE_SYSTEM_NAME STREQUAL "Darwin")
    set(supported_hosts aarch64-apple-darwin x86_64-apple-darwin)
    set(platform_test "defined(__APPLE__) && defined(__MACH__)")
elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    set(supported_hosts aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu)
    set(platform_test "defined(__linux__) && defined(__GLIBC__)")
elseif(CMAKE_SYSTEM_NAME STREQUAL "Windows" AND MSVC)
    set(supported_hosts x86_64-pc-windows-msvc)
    set(platform_test "defined(_WIN32) && defined(_MSC_VER)")
else()
    message(FATAL_ERROR "The C SDK supports macOS, Linux (glibc) and Windows (MSVC)")
endif()
if(CMAKE_CROSSCOMPILING OR NOT host IN_LIST supported_hosts OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "The C SDK requires a native 64-bit build on one of: ${supported_hosts} (Rust host: ${host})")
endif()

# CMake does not treat an Apple -arch selection as cross-compilation, and
# Visual Studio can target ARM64 on x64. Check the actual compiler target.
if(host MATCHES "^aarch64-")
    set(arch_test "defined(__aarch64__)")
    set(macos_arch arm64)
else()
    set(arch_test "(defined(__x86_64__) || defined(_M_X64)) && !defined(_M_ARM64EC)")
    set(macos_arch x86_64)
endif()
if(APPLE AND CMAKE_OSX_ARCHITECTURES AND NOT CMAKE_OSX_ARCHITECTURES STREQUAL macos_arch)
    message(FATAL_ERROR "The macOS SDK requires ${macos_arch} only, not ${CMAKE_OSX_ARCHITECTURES}")
endif()
include(CheckCSourceCompiles)
unset(rust_edlib_target_matches CACHE)
check_c_source_compiles("
    #ifdef __linux__
    #include <features.h>
    #endif
    #if !(${platform_test}) || !(${arch_test})
    #error C compiler target differs from the Rust host
    #endif
    int main(void) { return 0; }
" rust_edlib_target_matches)
if(NOT rust_edlib_target_matches)
    message(FATAL_ERROR "The C compiler must target the Rust host: ${host}")
endif()

set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS Cargo.toml sonames.txt)
execute_process(COMMAND "${CARGO}" metadata --locked --no-deps --format-version 1
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    OUTPUT_VARIABLE metadata COMMAND_ERROR_IS_FATAL ANY)
string(JSON version GET "${metadata}" packages 0 version)
# The Cargo library target also sets the DLL name embedded in the import library.
string(JSON count LENGTH "${metadata}" packages 0 targets)
math(EXPR last "${count} - 1")
foreach(i RANGE ${last})
    string(JSON kinds GET "${metadata}" packages 0 targets ${i} kind)
    if(kinds MATCHES "\"cdylib\"")
        string(JSON crate GET "${metadata}" packages 0 targets ${i} name)
        break()
    endif()
endforeach()
if(NOT crate)
    message(FATAL_ERROR "Missing cdylib target in rust-edlib-c/Cargo.toml")
endif()

set(cargo_dir "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(release "${cargo_dir}/${host}/release")
if(WIN32)
    set(shared_path "bin/${crate}.dll")
    set(archive "${crate}")
    install(FILES "${release}/${crate}.dll" DESTINATION bin)
    install(FILES "${release}/${crate}.dll.lib" DESTINATION lib RENAME rust_edlib.lib)
else()
    file(STRINGS sonames.txt identity REGEX "^${CMAKE_SYSTEM_NAME}=")
    if(NOT identity)
        message(FATAL_ERROR "Missing loader identity for ${CMAKE_SYSTEM_NAME} in sonames.txt")
    endif()
    string(REGEX REPLACE "^[^=]+=" "" soname "${identity}")
    get_filename_component(shared_name "${soname}" NAME)
    set(shared_path "lib/${shared_name}")
    set(archive rust_edlib_static)
    install(PROGRAMS "${release}/lib${crate}${CMAKE_SHARED_LIBRARY_SUFFIX}"
        DESTINATION lib RENAME "${shared_name}")

    # This relative link resolves only after installation, not in the build tree.
    set(shared_link "${CMAKE_CURRENT_BINARY_DIR}/librust_edlib${CMAKE_SHARED_LIBRARY_SUFFIX}")
    file(REMOVE "${shared_link}")
    file(CREATE_LINK "${shared_name}" "${shared_link}" SYMBOLIC)
    install(FILES "${shared_link}" DESTINATION lib)
endif()

# Keep Rust archives out of the shared library search tree for tools such as cgo.
set(static_name "${CMAKE_STATIC_LIBRARY_PREFIX}${archive}${CMAKE_STATIC_LIBRARY_SUFFIX}")
install(FILES "${release}/${CMAKE_STATIC_LIBRARY_PREFIX}${crate}${CMAKE_STATIC_LIBRARY_SUFFIX}"
    DESTINATION lib-static RENAME "${static_name}")

# Let Cargo track changes in both crates. Get the static link dependencies
# from the same compiler invocation that produces the archive.
add_custom_target(rust_edlib ALL
    COMMAND "${CARGO}" rustc --locked --release --lib --target "${host}"
        --target-dir "${cargo_dir}" -- "--print=native-static-libs=${cargo_dir}/native-libs"
    COMMAND "${CMAKE_COMMAND}" "-Dout=${CMAKE_CURRENT_BINARY_DIR}" "-Dversion=${version}"
        "-Dshared_path=${shared_path}" "-Dsoname=${soname}"
        "-Darchive=${archive}" "-Dstatic_name=${static_name}"
        "-DCMAKE_INSTALL_PREFIX=${CMAKE_INSTALL_PREFIX}"
        -P "${CMAKE_CURRENT_SOURCE_DIR}/cmake/ConfigurePackage.cmake"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    VERBATIM)

include(CMakePackageConfigHelpers)
write_basic_package_version_file("${CMAKE_CURRENT_BINARY_DIR}/rust_edlib-config-version.cmake"
    VERSION "${version}" COMPATIBILITY SameMajorVersion)
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/rust_edlib-config.cmake"
    "${CMAKE_CURRENT_BINARY_DIR}/rust_edlib-config-version.cmake" DESTINATION lib/cmake/rust_edlib)
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/rust_edlib.pc" "${CMAKE_CURRENT_BINARY_DIR}/rust_edlib-static.pc"
    DESTINATION lib/pkgconfig)
install(FILES include/rust_edlib.h DESTINATION include)
install(FILES examples/alignment.c examples/incremental.c examples/search.c DESTINATION share/rust_edlib/examples)
# The common notices live beside pyproject.toml so the sdist can carry them too.
install(FILES ../LICENSE ../rust-edlib-py/THIRD-PARTY-NOTICES DESTINATION share/licenses/rust_edlib)
