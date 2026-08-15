cmake_minimum_required(VERSION 3.25)
project(RunwayMP CXX C)

# Disable MSBuild vcpkg integration to prevent system vcpkg headers from conflicting with submodules
set(CMAKE_VS_GLOBALS "VcpkgEnabled=false" "VcpkgEnableManifest=false")

set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

set(CMAKE_WARN_DEPRECATED OFF CACHE BOOL "" FORCE)
set(CMAKE_SUPPRESS_DEVELOPER_WARNINGS ON CACHE BOOL "" FORCE)

# UE4SS normally proxies the Windows system dwmapi.dll. Leave this overridable via
# -DUE4SS_PROXY_PATH="..." when targeting a different proxy DLL.
set(UE4SS_PROXY_PATH "C:/Windows/System32/dwmapi.dll" CACHE FILEPATH "Path to DLL used for UE4SS proxy generation")

# 1. Add RE-UE4SS Submodule
add_subdirectory(SDK/RE-UE4SS)

# Fix for missing zydis target in sub-project if needed
if(TARGET Unreal AND TARGET Zydis)
    add_dependencies(Unreal Zydis)
    target_link_libraries(Unreal PUBLIC Zydis)
endif()
if(TARGET ASMHelper AND TARGET Zydis)
    add_dependencies(ASMHelper Zydis)
    target_link_libraries(ASMHelper PUBLIC Zydis)
endif()

# 2. Locate ENet strictly for RunwayMP without polluting global include paths
find_path(ENET_INCLUDE_DIR enet/enet.h
    PATHS "${CMAKE_SOURCE_DIR}/vcpkg_installed/x64-windows/include"
    NO_DEFAULT_PATH
)

find_library(ENET_LIBRARY NAMES enet enet64 enet_static
    PATHS "${CMAKE_SOURCE_DIR}/vcpkg_installed/x64-windows/lib"
    NO_DEFAULT_PATH
)

if(NOT ENET_INCLUDE_DIR OR NOT ENET_LIBRARY)
    message(FATAL_ERROR "ENet not found in vcpkg_installed directory!")
endif()

# 3. RunwayMP Mod Target
add_library(RunwayMP SHARED
    src/dllmain.cpp
    src/Network/NetworkManager.cpp
    src/Mod/RunwayMod.cpp
    src/Mod/UI/MenuManager.cpp
    src/Mod/Game/EntityManager.cpp
    src/RunwayMP.def
)

target_include_directories(RunwayMP PRIVATE
    ${CMAKE_SOURCE_DIR}/src
    ${ENET_INCLUDE_DIR}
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

target_link_libraries(RunwayMP PUBLIC UE4SS ${ENET_LIBRARY} ws2_32 winmm)

add_custom_command(TARGET RunwayMP POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_SOURCE_DIR}/dist
    COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:RunwayMP> ${CMAKE_SOURCE_DIR}/dist/$<TARGET_FILE_NAME:RunwayMP>
    COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_SOURCE_DIR}/dist/Mods/RunwayMP/dlls
    COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:RunwayMP> ${CMAKE_SOURCE_DIR}/dist/Mods/RunwayMP/dlls/$<TARGET_FILE_NAME:RunwayMP>
)
