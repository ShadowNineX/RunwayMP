set_xmakever("2.9.3")

-- Global definitions and compiler flags for Windows / MSVC
add_defines("WINVER=0x0A00", "_WIN32_WINNT=0x0A00", "WIN32", "_WINDOWS")
add_cxflags("/utf-8")

-- Local fixes for PolyHook's Unreal macro conflicts and raw_pdb's missing install target.
-- Glaze uses the standard xmake repository.
add_repositories("local-repo tools/xmake-packages")

-- Include RE-UE4SS submodule (SDK remains untouched)
includes("SDK/RE-UE4SS")

-- Override glaze version to v6.4.0 required by UE4SS
add_requires("glaze v6.4.0", { override = true, configs = { runtimes = get_mode_runtimes() } })

-- Dependencies
add_requires("enet", { configs = { runtimes = get_mode_runtimes() } })

-- Target dependency fixes for RE-UE4SS internal targets
target("SinglePassSigScanner")
    add_deps("Helpers")

-- Upstream currently generates its built-in SDK backend only in CMake.
-- Mirror that step here, keeping generated files outside the submodule.
rule("runway.ue4ss_builtin_backend")
    on_load(function (target)
        target:add("includedirs", path.join(target:autogendir(), "backend"))
    end)
    before_build(function (target)
        local root = get_config("ue4ssRoot")
        local template = io.readfile(path.join(root, "UE4SS/include/SDKGenerator/BuiltinSDKBackend.hpp.in"))
        local backend = io.readfile(path.join(root, "assets/UE4SS_SDK_Backends/UE4SS.json"))
        local content = template:gsub("@UE4SS_SDK_BACKEND_JSON@", function () return backend end)
        local output = path.join(target:autogendir(), "backend/SDKGenerator/BuiltinSDKBackend.hpp")
        if not os.isfile(output) or io.readfile(output) ~= content then
            os.mkdir(path.directory(output))
            io.writefile(output, content)
        end
    end)
rule_end()

target("UE4SS")
    -- Reopening a target from the parent scope drops inherited SDK rules;
    -- retain its dependency exports, compiler flags and output directory.
    add_rules("ue4ss.core", "runway.ue4ss_builtin_backend")

-- RunwayMP Mod Target
target("RunwayMP")
    add_rules("ue4ss.mod")
    add_packages("enet", "glaze")
    add_links("ws2_32", "winmm", "winhttp", "bcrypt")

    add_includedirs("src")
    add_includedirs("SDK/Runway-CXX-Headers")
    add_includedirs("SDK/RE-UE4SS/UE4SS/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/DynamicOutput/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/File/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Helpers/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Input/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/JSON/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/LuaMadeSimple/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/LuaRaw/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/generated_include")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal/Core")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal/CoreUObject")
    add_includedirs("SDK/RE-UE4SS/deps/first/Unreal/include/Unreal/Engine")

    add_files(
        "src/dllmain.cpp",
        "src/Network/NetworkManager.cpp",
        "src/Network/PlatformClient.cpp",
        "src/Network/ContentCache.cpp",
        "src/Network/SteamIdentity.cpp",
        "src/Mod/RunwayMod.cpp",
        "src/Mod/UI/MenuManager.cpp",
        "src/Mod/UI/NativeMenu.cpp",
        "src/Mod/Game/EntityManager.cpp",
        "src/Mod/Game/VehicleVisuals.cpp",
        "src/Mod/Game/VehicleCollision.cpp",
        "src/Mod/Game/LevelStateSync.cpp",
        "src/RunwayMP.def"
    )

    after_build(function (target)
        local dist_dir = path.join(os.projectdir(), "dist")
        local mod_dlls_dir = path.join(os.projectdir(), "dist/Mods/RunwayMP/dlls")
        local mod_scripts_dir = path.join(os.projectdir(), "dist/Mods/RunwayMP/Scripts")
        os.mkdir(dist_dir)
        os.mkdir(mod_dlls_dir)
        os.mkdir(mod_scripts_dir)
        os.cp(target:targetfile(), path.join(dist_dir, path.filename(target:targetfile())))
        os.cp(target:targetfile(), path.join(mod_dlls_dir, path.filename(target:targetfile())))
        os.cp(target:targetfile(), path.join(mod_dlls_dir, "main.dll"))
        if os.isfile(path.join(os.projectdir(), "src/Mod/main.lua")) then
            os.cp(path.join(os.projectdir(), "src/Mod/main.lua"), path.join(mod_scripts_dir, "main.lua"))
        end
        io.writefile(path.join(os.projectdir(), "dist/Mods/RunwayMP/enabled.txt"), "")
    end)

-- Exercises the production client against a real local relay, without Unreal.
target("NetworkSmoke")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_packages("enet")
    add_includedirs("src")
    add_files("tests/network_smoke.cpp", "src/Network/NetworkManager.cpp")
    add_links("ws2_32", "winmm")

target("NativeMenuTextTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_files("tests/native_menu_text.cpp")

target("RemoteMotionTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_files("tests/remote_motion.cpp")

-- Operator-only helper. It dynamically loads a separately provisioned Steam
-- runtime and is deliberately excluded from the client mod/package.
target("SteamAuthHelper")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_packages("glaze")
    add_files("tools/steam-auth/main.cpp")

target("PlatformClientTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_files("tests/platform_client.cpp", "src/Network/PlatformClient.cpp")
    add_links("winhttp")

target("ContentCacheTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    add_includedirs("src")
    add_packages("glaze")
    add_files("tests/content_cache.cpp", "src/Network/ContentCache.cpp")
    add_links("winhttp", "bcrypt")

-- Test-only Steam API shim. It is emitted into an isolated test directory and
-- is never an input to the mod packaging target.
target("SteamIdentityFakeApi")
    set_kind("shared")
    set_default(false)
    set_languages("cxx23")
    set_basename("steam_api64")
    set_targetdir(path.join("$(buildir)", "steam-identity-tests"))
    add_files("tests/steam_identity_fake.cpp")

target("SteamIdentityTests")
    set_kind("binary")
    set_default(false)
    set_languages("cxx23")
    set_targetdir(path.join("$(buildir)", "steam-identity-tests"))
    add_deps("SteamIdentityFakeApi")
    add_includedirs("src")
    add_files("tests/steam_identity.cpp", "src/Network/SteamIdentity.cpp")
