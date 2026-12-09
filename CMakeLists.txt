# SPDX-License-Identifier: MIT
cmake_minimum_required(VERSION 3.24)
project(venera VERSION 0.2.5 LANGUAGES C CXX)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type (Debug, Release, RelWithDebInfo, MinSizeRel)" FORCE)
endif()

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# The toolchain file names the MinGW triple, which the meson builds use too (cmake/meson.cmake).
if(NOT WIN32 OR NOT VENERA_MINGW_TRIPLE)
  message(FATAL_ERROR "Venera builds for the Windows guest only: configure with -DCMAKE_TOOLCHAIN_FILE=cmake/mingw-w64.cmake")
endif()

# ccache, from the dev shell, for our targets and the meson builds below (cmake/meson.cmake).
find_program(VENERA_CCACHE ccache)
if(VENERA_CCACHE)
  set(CMAKE_C_COMPILER_LAUNCHER "${VENERA_CCACHE}")
  set(CMAKE_CXX_COMPILER_LAUNCHER "${VENERA_CCACHE}")
endif()

option(VENERA_RELEASE "A release build, which CI sets for tags; any other is a develop build (of main)" OFF)

set(VENERA_WINKITS_DIR "${CMAKE_SOURCE_DIR}/refs/winkits" CACHE PATH
    "WDK/SDK headers extracted from the Microsoft.Windows.WDK.x64 / SDK.CPP NuGet packages (umd only)")

# Third-party headers: the Vulkan headers vkd3d-proton pins, and DirectX-Headers (git submodule, pinned).
add_library(venera-vulkan-headers INTERFACE)
target_include_directories(venera-vulkan-headers SYSTEM INTERFACE
    third_party/vkd3d-proton/khronos/Vulkan-Headers/include)
add_library(venera-directx-headers INTERFACE)
target_include_directories(venera-directx-headers SYSTEM INTERFACE
    third_party/DirectX-Headers/include third_party/DirectX-Headers/include/directx)

# The D3D12 and D3D11 implementations, each built with its own meson build: vkd3d-proton and DXVK
# (both git submodules).
include(cmake/meson.cmake)
include(cmake/vkd3d-proton.cmake)
include(cmake/dxvk.cmake)

add_subdirectory(umd)
add_subdirectory(tests/win)
# The 32-bit build (umd/CMakeLists.txt runs it for the installer) has only the UMDs and a probe (tests/win).
if(CMAKE_SIZEOF_VOID_P EQUAL 4)
  return()
endif()
add_subdirectory(svc)
# The control panel.
add_subdirectory(panel)

# The installer, with the driver package (pkg/) inside.
find_program(VENERA_CARGO cargo REQUIRED)
set(VENERA_DEBUG_GUEST_EXE "${CMAKE_SOURCE_DIR}/build/debug-channel/x86_64-pc-windows-gnu/release/venera-debug-guest.exe")
add_custom_target(venera-debug-guest
    COMMAND "${CMAKE_COMMAND}" -E env "CARGO_HOME=${CMAKE_SOURCE_DIR}/build/cargo-home"
            "${VENERA_CARGO}" build --locked --release
            --manifest-path "${CMAKE_SOURCE_DIR}/debug-channel/Cargo.toml"
            --target x86_64-pc-windows-gnu --target-dir "${CMAKE_SOURCE_DIR}/build/debug-channel"
            -p venera-debug-guest
    BYPRODUCTS "${VENERA_DEBUG_GUEST_EXE}"
    COMMENT "Building the Windows debug collector"
    VERBATIM)
add_subdirectory(setup)
