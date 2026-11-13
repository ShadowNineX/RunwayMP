use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=bridge");
    println!("cargo:rerun-if-changed=tools/build-ue4ss-sdk.ps1");
    println!("cargo:rerun-if-changed=tools/prepare-ue4ss-headers.ps1");
    if env::var_os("CARGO_FEATURE_UE4SS").is_none() {
        return;
    }
    assert_eq!(
        env::var("TARGET").unwrap(),
        "x86_64-pc-windows-msvc",
        "The UE4SS client requires Windows x64 MSVC."
    );
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let sdk = root.join("SDK/RE-UE4SS");
    let commit = Command::new("git")
        .args(["-C", sdk.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .expect("read the UE4SS submodule pin");
    assert!(
        commit.status.success(),
        "Cannot read the UE4SS SDK pin. Check submodule access."
    );
    assert_eq!(
        String::from_utf8_lossy(&commit.stdout).trim(),
        "d935b5b23bac03b65c14ae38382b02007204cc2e",
        "UE4SS SDK must match official v3.0.1."
    );
    let library_dir = root.join("build/ue4ss-v3.0.1/Output/Game__Shipping__Win64/bin");
    let provenance = fs::read_to_string(library_dir.join("UE4SS-v3.0.1.provenance"))
        .expect("Run tools/build-ue4ss-sdk.ps1 before the native client build.");
    assert!(
        provenance.contains("commit=d935b5b23bac03b65c14ae38382b02007204cc2e")
            && provenance.contains(
                "archive_sha256=4B47D4BCEDDD2F561A4E395BFA00924CCFC945AF576A2D0C613E6537846C57EC"
            ),
        "Import library must come from the verified official v3.0.1 archive."
    );
    let mut native = cc::Build::new();
    native
        .cpp(true)
        .flag("/std:c++23preview")
        .flag("/MD")
        .flag("/EHa")
        .flag("/utf-8")
        .warnings(false);
    for (name, value) in [
        ("UE_BUILD_SHIPPING", "1"),
        ("PLATFORM_WINDOWS", "1"),
        ("PLATFORM_MICROSOFT", "1"),
        ("OVERRIDE_PLATFORM_HEADER_NAME", "Windows"),
        ("UBT_COMPILED_PLATFORM", "Win64"),
        ("WINVER", "0x0A00"),
        ("_WIN32_WINNT", "0x0A00"),
        ("NOMINMAX", "1"),
    ] {
        native.define(name, value);
    }
    native
        .include(root.join("bridge"))
        .include(sdk.join("UE4SS/include"))
        .include(sdk.join("UE4SS/generated_include"));
    for library in [
        "DynamicOutput",
        "ASMHelper",
        "File",
        "Constructs",
        "Function",
        "Helpers",
        "Input",
        "JSON",
        "LuaMadeSimple",
        "LuaRaw",
        "Unreal",
    ] {
        native.include(sdk.join("deps/first").join(library).join("include"));
    }
    for relative in [
        "deps/first/Unreal/generated_include",
        "deps/first/Unreal/include/Unreal",
        "deps/first/Unreal/include/Unreal/Core",
    ] {
        native.include(sdk.join(relative));
    }
    for relative in [
        "ImGuiColorTextEdit-6d943aba9f7cef05da80b86dbb0253b63818f95c",
        "imgui-81160fee56027226bc80b48e196d0332f5541a8c",
        "zydis-569320ad3c4856da13b9dbf1f0d9e20bda63870e/include",
        "zycore-c-74620eefd233bec20daeb66e78e744ff06e273b7/include",
    ] {
        let headers = root.join("build/ue4ss-headers").join(relative);
        assert!(
            headers.is_dir(),
            "Run tools/prepare-ue4ss-headers.ps1 to prepare pinned SDK headers."
        );
        native.include(headers);
    }
    let mut sources: Vec<_> = fs::read_dir(root.join("bridge"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "cpp"))
        .collect();
    sources.sort();
    assert!(!sources.is_empty(), "UE4SS ABI bridge source is missing.");
    if env::var_os("CARGO_FEATURE_DEV_TOOLS").is_some() {
        native.define("RUNWAYMP_DEV_TOOLS", None);
        let imgui = root.join("build/ue4ss-headers/imgui-81160fee56027226bc80b48e196d0332f5541a8c");
        sources.extend(
            [
                "imgui.cpp",
                "imgui_draw.cpp",
                "imgui_tables.cpp",
                "imgui_widgets.cpp",
            ]
            .map(|name| imgui.join(name)),
        );
    }
    native.files(sources).compile("runwaymp_ue4ss_bridge");
    println!("cargo:rustc-link-search=native={}", library_dir.display());
    println!("cargo:rustc-link-lib=UE4SS");
}
