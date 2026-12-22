cmake_minimum_required(VERSION 3.16)
project(rose_rmlui_bridge LANGUAGES C CXX)

find_package(PkgConfig REQUIRED)
pkg_check_modules(ROSE_FREETYPE REQUIRED freetype2)
list(PREPEND CMAKE_PREFIX_PATH "${ROSE_FREETYPE_PREFIX}")
find_package(Freetype REQUIRED)

set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(RMLUI_FONT_ENGINE freetype CACHE STRING "" FORCE)
set(RMLUI_SAMPLES OFF CACHE BOOL "" FORCE)
set(RMLUI_LUA_BINDINGS OFF CACHE BOOL "" FORCE)
set(RMLUI_LOTTIE_PLUGIN OFF CACHE BOOL "" FORCE)
set(RMLUI_SVG_PLUGIN OFF CACHE BOOL "" FORCE)
set(RMLUI_TRACY_PROFILING OFF CACHE BOOL "" FORCE)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/lib")
add_subdirectory("${ROSE_RMLUI_SOURCE_DIR}" rmlui EXCLUDE_FROM_ALL)

add_library(rose_rmlui_bridge STATIC bridge.cpp)
target_compile_features(rose_rmlui_bridge PRIVATE cxx_std_17)
target_link_libraries(rose_rmlui_bridge PRIVATE RmlUi::Core Freetype::Freetype)

# Cargo needs the native link directories too; static archives do not carry
# their CMake link interface to the final executable.
file(GENERATE OUTPUT "${CMAKE_BINARY_DIR}/link-$<CONFIG>.txt" CONTENT
    "$<TARGET_FILE_DIR:rose_rmlui_bridge>\n$<TARGET_FILE:Freetype::Freetype>\n")
