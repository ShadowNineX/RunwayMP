-- Still required with UE4SS 527a483b: the upstream package builds, but compiling
-- Unreal's Hooks.cpp fails when ensure expands inside asmjit/core/zone.h.
package("polyhook_2")
    set_urls("https://github.com/stevemk14ebr/PolyHook_2_0.git")
    add_versions("v2.0.0", "298d56210b9d9e66cde8f96481d6053925c6ae15")
    add_versions("v2.0.0-legacy", "fd2a88f09c8ae89440858fc52573656141013c7f")

    add_deps("cmake", "zydis", "zycore")

    on_install(function (package)
        local configs = {}

        table.insert(configs, "-DCMAKE_BUILD_TYPE=" .. (package:debug() and "Debug" or "Release"))
        table.insert(configs, "-DBUILD_SHARED_LIBS=OFF")
        table.insert(configs, "-DPOLYHOOK_BUILD_SHARED_LIB=OFF")
        table.insert(configs, "-DPOLYHOOK_USE_EXTERNAL_ZYDIS=ON")
        table.insert(configs, "-DASMJIT_STATIC=ON")
        table.insert(configs, "-DZYDIS_LIBRARY=Zydis")
        table.insert(configs, "-DZYCORE_LIBRARY=Zycore")

        import("package.tools.cmake").install(package, configs, { packagedeps = { "zycore", "zydis" } })

        -- Protect all installed polyhook2 / asmjit headers against Unreal macro conflicts (ensure, check, verify)
        local inc_dir = package:installdir("include")
        local headers = os.files(path.join(inc_dir, "**.h"))
        local hpp_headers = os.files(path.join(inc_dir, "**.hpp"))
        for _, h in ipairs(hpp_headers) do
            table.insert(headers, h)
        end
        for _, header in ipairs(headers) do
            local content = io.readfile(header)
            if content and not content:find("RC_POLYHOOK_MACRO_GUARD", 1, true) then
                content = "// RC_POLYHOOK_MACRO_GUARD\n#pragma push_macro(\"check\")\n#undef check\n#pragma push_macro(\"ensure\")\n#undef ensure\n#pragma push_macro(\"verify\")\n#undef verify\n" .. content .. "\n#pragma pop_macro(\"verify\")\n#pragma pop_macro(\"ensure\")\n#pragma pop_macro(\"check\")\n"
                io.writefile(header, content)
            end
        end
    end)
package_end()
