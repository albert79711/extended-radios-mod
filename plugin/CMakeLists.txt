cmake_minimum_required(VERSION 3.24)
project(extended_radios LANGUAGES CXX)

add_library(extended_radios SHARED
    src/plugin.cpp
)

set_target_properties(extended_radios PROPERTIES
    PREFIX ""
    OUTPUT_NAME "extended-radios"
    SUFFIX ".asi"
    CXX_STANDARD 20
    CXX_STANDARD_REQUIRED ON
    CXX_EXTENSIONS OFF
)

target_include_directories(extended_radios PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor"
)

if(MSVC)
    set_property(TARGET extended_radios PROPERTY
        MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
    target_compile_options(extended_radios PRIVATE /W4 /WX /permissive- /utf-8)
else()
    target_compile_options(extended_radios PRIVATE -Wall -Wextra -Wpedantic)
    target_link_options(extended_radios PRIVATE
        -static -static-libgcc -static-libstdc++ -s)
endif()
