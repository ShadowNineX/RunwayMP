cmake_minimum_required(VERSION 3.22)
set(CMAKE_WARN_DEPRECATED OFF CACHE BOOL "" FORCE)
set(CMAKE_SUPPRESS_DEVELOPER_WARNINGS ON CACHE BOOL "" FORCE)

project(RunwayMP LANGUAGES CXX)

if(WIN32 AND NOT MSVC)
    message(FATAL_ERROR "RE-UE4SS and RunwayMP require Visual Studio MSVC (x64) on Windows. MinGW GCC is not supported due to MSVC C++ extensions in RE-UE4SS headers. Please select the Visual Studio MSVC Kit/Generator in VS Code / IDE.")
endif()

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
    set(CMAKE_BUILD_TYPE Game__Shipping__Win64 CACHE STRING "Choose build type" FORCE)
endif()

set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

set(CMAKE_DISABLE_FIND_PACKAGE_fmt ON)
set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} /FS /I\"${CMAKE_BINARY_DIR}/_deps/fmt-src/include\"")

# Make sure FetchContent fmt header takes precedence over vcpkg fmt header to prevent macro 'check' collision
include_directories(BEFORE ${CMAKE_BINARY_DIR}/_deps/fmt-src/include)

add_subdirectory(SDK/RE-UE4SS)


if(TARGET Unreal AND TARGET Zydis)
    add_dependencies(Unreal Zydis)
    target_link_libraries(Unreal PUBLIC Zydis)
endif()
if(TARGET ASMHelper AND TARGET Zydis)
    add_dependencies(ASMHelper Zydis)
    target_link_libraries(ASMHelper PUBLIC Zydis)
endif()

# RunwayMP Mod Target
add_library(RunwayMP SHARED
    src/dllmain.cpp
)

target_include_directories(RunwayMP PRIVATE
    ${CMAKE_SOURCE_DIR}/SDK/Runway-CXX-Headers
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/UE4SS/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/DynamicOutput/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/File/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/Helpers/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/Input/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/JSON/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/LuaMadeSimple/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/LuaRaw/include
    ${CMAKE_SOURCE_DIR}/SDK/RE-UE4SS/deps/first/Unreal/include
)

target_link_libraries(RunwayMP PUBLIC UE4SS)

add_custom_command(TARGET RunwayMP POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_SOURCE_DIR}/dist
    COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:RunwayMP> ${CMAKE_SOURCE_DIR}/dist/$<TARGET_FILE_NAME:RunwayMP>
    COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_SOURCE_DIR}/dist/Mods/RunwayMP/dlls
    COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:RunwayMP> ${CMAKE_SOURCE_DIR}/dist/Mods/RunwayMP/dlls/$<TARGET_FILE_NAME:RunwayMP>
)
