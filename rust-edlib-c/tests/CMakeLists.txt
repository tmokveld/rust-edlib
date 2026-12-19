cmake_minimum_required(VERSION 3.22)
project(rust_edlib_consumers LANGUAGES C CXX)

find_package(rust_edlib CONFIG REQUIRED)
find_package(Threads REQUIRED)
enable_testing()

option(RUST_EDLIB_SANITIZE "Instrument native consumers with ASan and UBSan" OFF)
set(RUST_EDLIB_BASELINE_PREFIX "" CACHE PATH "Previous installed ABI 1 SDK for the replacement test")

set(CMAKE_C_STANDARD 99)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS OFF)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_NO_SYSTEM_FROM_IMPORTED ON)
if(MSVC)
    set(CMAKE_C_STANDARD 11) # MSVC has no /std:c99 switch.
    add_compile_options(/W4)
else()
    add_compile_options(-Wall -Wextra -pedantic-errors)
endif()
if(RUST_EDLIB_SANITIZE)
    if(MSVC OR NOT CMAKE_C_COMPILER_ID MATCHES "GNU|Clang" OR NOT CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
        message(FATAL_ERROR "RUST_EDLIB_SANITIZE requires GCC or Clang with ASan and UBSan")
    endif()
    add_compile_options(-fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer)
    add_link_options(-fsanitize=address,undefined)
endif()

function(consume name library)
    add_executable(${name} ${ARGN})
    target_link_libraries(${name} PRIVATE ${library})
    add_test(NAME ${name} COMMAND ${name})
    set_tests_properties(${name} PROPERTIES TIMEOUT 30)
    if(WIN32 AND library STREQUAL "rust_edlib::rust_edlib")
        set_tests_properties(${name} PROPERTIES ENVIRONMENT_MODIFICATION
            "PATH=path_list_prepend:$<TARGET_FILE_DIR:rust_edlib::rust_edlib>")
    endif()
endfunction()

consume(c_shared rust_edlib::rust_edlib consumer.c incremental.c search.c)
consume(c_static rust_edlib::rust_edlib_static consumer.c incremental.c search.c)
if(UNIX AND NOT APPLE)
    target_link_libraries(c_shared PRIVATE m)
    target_link_libraries(c_static PRIVATE m)
endif()
set_property(TARGET c_shared c_static APPEND PROPERTY COMPILE_DEFINITIONS
    "RUST_EDLIB_SDK_VERSION=\"${rust_edlib_VERSION}\"")
consume(cxx_shared rust_edlib::rust_edlib consumer.cpp)
consume(cxx_static rust_edlib::rust_edlib_static consumer.cpp)
target_link_libraries(cxx_shared PRIVATE Threads::Threads)
target_link_libraries(cxx_static PRIVATE Threads::Threads)

# Resolve ABI 1 symbols in the already loaded runtime, not a second copy.
if(WIN32)
    set(runtime rust_edlib_1.dll)
else()
    if(APPLE)
        set(soname librust_edlib.1.dylib)
        set(origin "@loader_path")
    else()
        set(soname librust_edlib.so.1)
        set(origin "$ORIGIN")
    endif()
    set(runtime "$<TARGET_FILE_DIR:rust_edlib::rust_edlib>/${soname}")
endif()
target_compile_definitions(c_shared PRIVATE "RUST_EDLIB_RUNTIME=\"${runtime}\"")
target_link_libraries(c_shared PRIVATE ${CMAKE_DL_LIBS})

# Exercise the shipped sources, including after relocating the SDK.
get_filename_component(sdk "${rust_edlib_DIR}/../../.." ABSOLUTE)
foreach(example IN ITEMS alignment incremental search)
    consume(example_${example} rust_edlib::rust_edlib "${sdk}/share/rust_edlib/examples/${example}.c")
endforeach()

# Build once against the old SDK. Search beside the executable, never in
# either SDK, so replacing just the runtime exercises the original binary.
if(RUST_EDLIB_BASELINE_PREFIX)
    if(WIN32)
        set(baseline "${RUST_EDLIB_BASELINE_PREFIX}/bin/${runtime}")
        set(link_library "${RUST_EDLIB_BASELINE_PREFIX}/lib/rust_edlib.lib")
    else()
        set(baseline "${RUST_EDLIB_BASELINE_PREFIX}/lib/${soname}")
        set(link_library "${baseline}")
    endif()
    add_executable(abi_v1 v1.c "${RUST_EDLIB_BASELINE_PREFIX}/include/rust_edlib.h")
    target_include_directories(abi_v1 PRIVATE "${RUST_EDLIB_BASELINE_PREFIX}/include")
    target_link_libraries(abi_v1 PRIVATE "${link_library}" ${CMAKE_DL_LIBS})
    set_target_properties(abi_v1 PROPERTIES
        RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/v1"
        BUILD_WITH_INSTALL_RPATH YES INSTALL_RPATH "${origin}")
    add_test(NAME abi_v1 COMMAND "${CMAKE_COMMAND}"
        "-Dprogram=$<TARGET_FILE:abi_v1>" "-Dbaseline=${baseline}"
        "-Dcandidate=$<TARGET_FILE:rust_edlib::rust_edlib>"
        -P "${CMAKE_CURRENT_SOURCE_DIR}/replace.cmake")
    set_tests_properties(abi_v1 PROPERTIES TIMEOUT 30)
endif()
