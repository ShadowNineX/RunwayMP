#include "runwaymp_bridge.h"
#include "object_identity.hpp"

#include <Mod/CppUserModBase.hpp>
#include <DynamicOutput/DynamicOutput.hpp>
#include <Unreal/FWeakObjectPtr.hpp>
#include <Unreal/Hooks.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/UAssetRegistry.hpp>
#include <Unreal/UAssetRegistryHelpers.hpp>
#include <Unreal/UObjectArray.hpp>
#include <Unreal/UObject.hpp>
#include <Unreal/UFunction.hpp>
#include <Unreal/FFrame.hpp>
#include <Unreal/UnrealVersion.hpp>
#include <Unreal/UClass.hpp>
#include <Unreal/UScriptStruct.hpp>
#include <Unreal/World.hpp>
#include <Unreal/GameplayStatics.hpp>
#include <Unreal/Transform.hpp>
#include <Unreal/Property/FObjectProperty.hpp>
#include <Unreal/Property/FArrayProperty.hpp>
#include <Unreal/Property/FStructProperty.hpp>
#include <Unreal/Property/FBoolProperty.hpp>
#include <Unreal/Property/FStrProperty.hpp>
#include <Unreal/Property/FTextProperty.hpp>
#include <Unreal/Property/FNameProperty.hpp>
#include <Unreal/Property/FEnumProperty.hpp>
#include <Unreal/Property/NumericPropertyTypes.hpp>

#include <Windows.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

// Rust owns all behaviour.  These calls are deliberately small and have no
// C++ game/menu/network policy hidden behind them.
extern "C" void runwaymp_tick(std::uint64_t monotonic_ms);
extern "C" bool runwaymp_event(std::uint64_t object, const char* function_name, bool guarded);
extern "C" void runwaymp_shutdown();
extern "C" bool runwaymp_shutdown_complete();
extern "C" void runwaymp_fault();
#ifdef RUNWAYMP_DEV_TOOLS
extern "C" void runwaymp_debug_tab();
extern "C" bool runwaymp_debug_tab_enabled();

extern "C" void rm_imgui_bind(ImGuiContext* context, ImGuiMemAllocFunc allocate,
                               ImGuiMemFreeFunc release, void* user_data) {
    ImGui::SetCurrentContext(context);
    ImGui::SetAllocatorFunctions(allocate, release, user_data);
}
extern "C" void rm_imgui_text(const char* first, const char* end) {
    ImGui::TextUnformatted(first, end);
}
extern "C" void rm_imgui_separator() { ImGui::Separator(); }
extern "C" bool rm_imgui_button(const char* label) { return ImGui::Button(label); }
#endif

void release_all_frames();

namespace {
using namespace RC::Unreal;

constexpr EObjectFlags kDestroyedFlags = static_cast<EObjectFlags>(RF_BeginDestroyed | RF_FinishDestroyed);

std::atomic_bool g_active{false};
std::atomic_bool g_events{false};
std::atomic_bool g_hooks_registered{false};
std::atomic_bool g_faulted{false};
std::atomic_bool g_fault_cleanup_dispatched{false};
std::atomic_bool g_uninstall_cleanup_requested{false};
std::atomic_bool g_uninstall_cleanup_complete{false};

// Keep SEH in trivial leaf functions. MSVC rejects __try in functions that
// own C++ objects, and these leaves keep unwinding rules out of the bridge.
bool safe_rust_event(std::uint64_t object, const char* name, bool guarded, bool* suppress) {
    __try { *suppress = runwaymp_event(object, name, guarded); return true; }
    __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
bool safe_rust_tick(std::uint64_t ms) {
    __try { runwaymp_tick(ms); return true; }
    __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
void safe_rust_fault() { __try { runwaymp_fault(); } __except (EXCEPTION_EXECUTE_HANDLER) {} }
void safe_rust_shutdown() { __try { runwaymp_shutdown(); } __except (EXCEPTION_EXECUTE_HANDLER) {} }
bool safe_process_event(UObject* target, UFunction* function, void* params) {
    __try { target->ProcessEvent(function, params); return true; }
    __except (EXCEPTION_EXECUTE_HANDLER) { return false; }
}
void safe_destroy_actor(AActor* actor) {
    __try { if (actor) actor->K2_DestroyActor(); }
    __except (EXCEPTION_EXECUTE_HANDLER) {}
}

struct HandleEntry {
    FWeakObjectPtr weak{};
    FUObjectItem* item{};
    runwaymp::bridge::ObjectIdentity identity{};
};
std::mutex g_handles_lock;
std::vector<HandleEntry> g_handles;
std::vector<std::size_t> g_free_handles;
std::unordered_map<std::uintptr_t, std::size_t> g_object_indices;
std::atomic<DWORD> g_game_thread_id{};
std::atomic_bool g_handle_registry_alive{false};

std::uint64_t retain(UObject* object);
UObject* resolve(std::uint64_t handle);
struct CheckedWeakObject {
    std::uint64_t handle{};
    void operator=(UObject* object) { handle = retain(object); }
    UObject* Get() const { return resolve(handle); }
};

struct CallFrame {
    CheckedWeakObject target{};
    CheckedWeakObject function{};
    std::vector<std::byte> params;
    // A reflected call can synchronously invoke a hooked Blueprint callback.
    // Keep the buffer alive until ProcessEvent returns if that callback drops
    // the Rust CallFrame re-entrantly.
    bool in_call{};
    bool release_requested{};
};
std::mutex g_frames_lock;
std::unordered_map<std::uint64_t, std::shared_ptr<CallFrame>> g_frames;
std::atomic_uint64_t g_next_frame{1};

std::wstring wide(const char* value) {
    if (!value || !*value) return {};
    const int required = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value, -1, nullptr, 0);
    if (!required) return {};
    // required includes the terminating NUL.  Reserve room for it before the
    // Windows conversion, then remove it from the C++ string length.
    std::wstring result(static_cast<size_t>(required), L'\0');
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value, -1, result.data(), required)) return {};
    result.resize(static_cast<size_t>(required - 1));
    return result;
}

bool utf8(const std::wstring& value, char* output, std::size_t cap) {
    if (!output || cap == 0) return false;
    const int required = WideCharToMultiByte(CP_UTF8, 0, value.c_str(), -1, nullptr, 0, nullptr, nullptr);
    if (!required || static_cast<std::size_t>(required) > cap) { output[0] = '\0'; return false; }
    return WideCharToMultiByte(CP_UTF8, 0, value.c_str(), -1, output, required, nullptr, nullptr) != 0;
}

std::string narrow(std::wstring_view value) {
    if (value.empty()) return {};
    const int required = WideCharToMultiByte(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), nullptr, 0, nullptr, nullptr);
    std::string result(static_cast<std::size_t>(required), '\0');
    if (required) WideCharToMultiByte(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), result.data(), required, nullptr, nullptr);
    return result;
}

bool safe_object(UObject* object) {
    // Reflected class-default libraries are valid function hosts (for example
    // Default__GameplayStatics); only lifecycle-destroy flags make a handle
    // unsafe.  rm_find_first below remains instance-only.
    return object && !object->HasAnyFlags(kDestroyedFlags);
}

bool on_game_thread() {
    const DWORD id = g_game_thread_id.load();
    return g_handle_registry_alive.load() && id && GetCurrentThreadId() == id;
}

void invalidate_handle(std::size_t index) {
    auto& entry = g_handles[index];
    if (!entry.identity.occupied) return;
    g_object_indices.erase(entry.identity.address);
    entry.weak = nullptr;
    entry.item = nullptr;
    entry.identity.invalidate();
    if (entry.identity.reusable()) g_free_handles.push_back(index);
}

class ObjectDeleteListener final : public FUObjectDeleteListener {
public:
    void NotifyUObjectDeleted(const UObjectBase* object, int32 index) override {
        // No UObject dereferences or hook/frame locks from a GC callback.
        const auto key = reinterpret_cast<std::uintptr_t>(object);
        std::scoped_lock lock(g_handles_lock);
        const auto found = g_object_indices.find(key);
        if (found != g_object_indices.end() &&
            g_handles[found->second].identity.matches_deleted(key, index)) {
            invalidate_handle(found->second);
        }
    }
    void OnUObjectArrayShutdown() override {
        g_handle_registry_alive.store(false);
        g_events.store(false);
        g_active.store(false);
        {
            std::scoped_lock lock(g_handles_lock);
            for (std::size_t index = 0; index < g_handles.size(); ++index) invalidate_handle(index);
        }
        UObjectArray::RemoveUObjectDeleteListener(this);
    }
};
ObjectDeleteListener g_object_delete_listener;

UObject* resolve_entry(HandleEntry& entry) {
    if (!entry.identity.occupied || !entry.item) return nullptr;
    // Item addresses are stable in the pinned SDK until array shutdown. Check
    // the slot before ever dereferencing the stored object's equality key.
    UObject* actual = entry.item->GetUObject();
    const auto address = reinterpret_cast<std::uintptr_t>(actual);
    const bool valid_item = address == entry.identity.address &&
                            UObjectArray::IsValid(entry.item, false) && safe_object(actual);
    const bool serial_matches = valid_item && entry.weak.SerialNumbersMatch(entry.item);
    if (!entry.identity.matches_slot(address, valid_item, serial_matches)) return nullptr;
    if (!entry.identity.had_native_serial) {
        entry.weak = actual;
        entry.identity.observe_native_serial(entry.weak.Get() == actual);
    }
    return actual;
}

std::uint64_t retain(UObject* object) {
    if (!on_game_thread() || !g_handle_registry_alive.load() || !safe_object(object)) return 0;
    const auto native_index = object->GetInternalIndex();
    if (native_index < 0) return 0;
    FUObjectItem* item = object->GetObjectItem();
    if (!item || item->GetUObject() != object || !UObjectArray::IsValid(item, false)) return 0;
    std::scoped_lock lock(g_handles_lock);
    if (!g_handle_registry_alive.load()) return 0;
    const auto key = reinterpret_cast<std::uintptr_t>(object);
    if (const auto found = g_object_indices.find(key); found != g_object_indices.end()) {
        const auto index = found->second;
        if (resolve_entry(g_handles[index]) == object) {
            return (static_cast<std::uint64_t>(g_handles[index].identity.generation) << 32) | (index + 1);
        }
        invalidate_handle(index);
    }
    std::size_t index{};
    if (g_free_handles.empty()) {
        if (g_handles.size() >= UINT32_MAX) return 0;
        index = g_handles.size();
        g_handles.emplace_back();
    } else {
        index = g_free_handles.back();
        g_free_handles.pop_back();
    }
    auto& entry = g_handles[index];
    entry.item = item;
    entry.weak = object;
    if (!entry.identity.bind(key, native_index, entry.weak.Get() == object)) {
        entry.weak = nullptr;
        entry.item = nullptr;
        return 0;
    }
    static unsigned zero_serial_reports{};
    if (!entry.identity.had_native_serial && entry.weak.SerialNumbersMatch(item) && zero_serial_reports < 8) {
        ++zero_serial_reports;
        RC::Output::send(STR("[RunwayMP] Listener-backed live object with zero native weak serial: {} {} (pid {}).\n"),
                         object->GetClassPrivate()->GetName(), object->GetName(), GetCurrentProcessId());
    }
    g_object_indices.emplace(key, index);
    return (static_cast<std::uint64_t>(entry.identity.generation) << 32) | (index + 1);
}

UObject* resolve(std::uint64_t handle) {
    if (!on_game_thread() || !g_handle_registry_alive.load() || !handle) return nullptr;
    std::scoped_lock lock(g_handles_lock);
    if (!g_handle_registry_alive.load()) return nullptr;
    const auto generation = static_cast<std::uint32_t>(handle >> 32);
    const auto raw_index = static_cast<std::uint32_t>(handle);
    if (!raw_index) return nullptr;
    const std::size_t index = static_cast<std::size_t>(raw_index - 1);
    if (index >= g_handles.size() || !g_handles[index].identity.matches_handle(generation)) return nullptr;
    if (auto* object = resolve_entry(g_handles[index])) return object;
    invalidate_handle(index);
    return nullptr;
}

FProperty* find_property(UStruct* type, std::wstring_view name) {
    if (!type || name.empty()) return nullptr;
    // FName display spelling depends on which casing entered the name pool
    // first. Compare Unreal identities, including numeric suffixes, rather
    // than case-sensitive display strings (for example settings/Settings).
    const std::wstring terminated_name(name);
    const FName wanted(terminated_name.c_str(), FNAME_Find);
    if (!wanted) return nullptr;
    for (FProperty* property : type->ForEachPropertyInChain()) {
        if (property && property->GetFName() == wanted) return property;
    }
    return nullptr;
}

void report_property_issue(UObject* object, const char* path, const wchar_t* detail) {
    if (!safe_object(object) || !path) return;
    const auto class_name = object->GetClassPrivate()->GetName();
    const auto property_path = wide(path);
    const auto key = class_name + L"." + property_path + L":" + detail;
    static std::mutex lock;
    static std::unordered_map<std::wstring, bool> reported;
    std::scoped_lock guard(lock);
    if (reported.size() >= 128 || reported.contains(key)) return;
    reported.emplace(key, true);
    RC::Output::send(STR("[RunwayMP] Property {}.{}: {} (pid {}).\n"),
                     class_name, property_path, detail, GetCurrentProcessId());
}

struct PropertyRef { FProperty* property{}; void* address{}; };

bool resolve_path(UStruct* type, void* container, const char* path, PropertyRef& result) {
    if (!type || !container || !path || !*path) return false;
    std::wstring remaining = wide(path);
    if (remaining.empty()) return false;
    while (true) {
        const auto dot = remaining.find(L'.');
        const std::wstring segment = remaining.substr(0, dot);
        const auto open = segment.find(L'[');
        const std::wstring property_name = open == std::wstring::npos ? segment : segment.substr(0, open);
        FProperty* property = find_property(type, property_name);
        if (!property) return false;
        void* address = property->ContainerPtrToValuePtr<void>(container);
        if (open != std::wstring::npos) {
            const auto close = segment.find(L']', open + 1);
            if (close == std::wstring::npos || close + 1 != segment.size() || !property->IsA<FArrayProperty>()) return false;
            std::size_t index{};
            try { index = static_cast<std::size_t>(std::stoull(segment.substr(open + 1, close - open - 1))); }
            catch (...) { return false; }
            auto* array_property = static_cast<FArrayProperty*>(property);
            auto* array = static_cast<FScriptArray*>(address);
            if (index > static_cast<std::size_t>(INT32_MAX) || !array->IsValidIndex(static_cast<int32>(index))) return false;
            property = array_property->GetInner();
            if (!property) return false;
            address = static_cast<std::byte*>(array->GetData()) + index * property->GetElementSize();
        }
        if (dot == std::wstring::npos) { result = {property, address}; return true; }
        remaining.erase(0, dot + 1);
        if (property->IsA<FStructProperty>()) {
            auto* struct_property = static_cast<FStructProperty*>(property);
            type = struct_property->GetStruct();
            container = address;
        } else if (property->IsA<FObjectProperty>()) {
            auto* object_property = static_cast<FObjectProperty*>(property);
            UObject* nested = object_property->GetObjectPropertyValue(address);
            if (!safe_object(nested)) return false;
            type = nested->GetClassPrivate();
            container = nested;
        } else return false;
    }
}

bool resolve_property(UObject* object, const char* path, PropertyRef& result) {
    return safe_object(object) && resolve_path(object->GetClassPrivate(), object, path, result);
}

bool resolve_parameter_path(UFunction* function, void* storage, const char* path, bool input, PropertyRef& result) {
    if (!function || !storage || !path || !*path) return false;
    const std::wstring wide_path = wide(path);
    const auto root_end = wide_path.find_first_of(L".[");
    FProperty* root = find_property(function, wide_path.substr(0, root_end));
    if (!root || !root->HasAnyPropertyFlags(CPF_Parm)) return false;
    if (input && root->HasAnyPropertyFlags(CPF_ReturnParm)) return false;
    return resolve_path(function, storage, path, result);
}

bool write_value(FProperty* property, void* address, const RmValue& value) {
    if (!property || !address) return false;
    if (value.kind == RM_PROPERTY && value.data && value.len) {
        const auto* bytes = static_cast<const char*>(value.data);
        std::string source_path(bytes, value.len);
        PropertyRef source{};
        if (!resolve_property(resolve(value.object), source_path.c_str(), source)) return false;
        bool compatible = false;
        if (property->IsA<FStructProperty>() && source.property->IsA<FStructProperty>()) {
            compatible = static_cast<FStructProperty*>(property)->GetStruct() == static_cast<FStructProperty*>(source.property)->GetStruct();
        } else {
            compatible = (property->IsA<FObjectProperty>() && source.property->IsA<FObjectProperty>()) ||
                         (property->IsA<FStrProperty>() && source.property->IsA<FStrProperty>()) ||
                         (property->IsA<FTextProperty>() && source.property->IsA<FTextProperty>()) ||
                         (property->IsA<FNameProperty>() && source.property->IsA<FNameProperty>()) ||
                         (property->IsA<FBoolProperty>() && source.property->IsA<FBoolProperty>()) ||
                         (property->IsA<FIntProperty>() && source.property->IsA<FIntProperty>()) ||
                         (property->IsA<FUInt32Property>() && source.property->IsA<FUInt32Property>()) ||
                         (property->IsA<FByteProperty>() && source.property->IsA<FByteProperty>());
        }
        if (!compatible || property->GetSize() != source.property->GetSize()) return false;
        property->CopyCompleteValue(address, source.address);
        return true;
    }
    if (property->IsA<FObjectProperty>() && value.kind == RM_OBJECT) {
        auto* target = resolve(value.object);
        static_cast<FObjectProperty*>(property)->SetObjectPropertyValue(address, target);
        return true;
    }
    if (property->IsA<FBoolProperty>() && value.kind == RM_BOOL) {
        static_cast<FBoolProperty*>(property)->SetPropertyValue(address, value.number != 0.0); return true;
    }
    if (property->IsA<FIntProperty>() && value.kind == RM_I32) {
        static_cast<FIntProperty*>(property)->SetPropertyValue(address, static_cast<std::int32_t>(value.number)); return true;
    }
    if (property->IsA<FUInt32Property>() && value.kind == RM_U32) {
        static_cast<FUInt32Property*>(property)->SetPropertyValue(address, static_cast<std::uint32_t>(value.number)); return true;
    }
    if (property->IsA<FByteProperty>() && (value.kind == RM_U32 || value.kind == RM_I32)) {
        static_cast<FByteProperty*>(property)->SetPropertyValue(address, static_cast<std::uint8_t>(value.number)); return true;
    }
    if (property->IsA<FEnumProperty>() && (value.kind == RM_U32 || value.kind == RM_I32)) {
        auto* numeric = static_cast<FEnumProperty*>(property)->GetUnderlyingProperty();
        if (!numeric || !numeric->IsInteger()) return false;
        numeric->SetIntPropertyValue(address, static_cast<std::uint64_t>(value.number)); return true;
    }
    if (property->IsA<FFloatProperty>() && value.kind == RM_F32) {
        static_cast<FFloatProperty*>(property)->SetPropertyValue(address, static_cast<float>(value.number)); return true;
    }
    if (property->IsA<FDoubleProperty>() && value.kind == RM_F32) {
        static_cast<FDoubleProperty*>(property)->SetPropertyValue(address, value.number); return true;
    }
    if (property->IsA<FStrProperty>() && (value.kind == RM_STRING || value.kind == RM_TEXT) && value.data) {
        const auto* chars = static_cast<const char*>(value.data);
        std::string source(chars, value.len);
        const auto converted = wide(source.c_str());
        static_cast<FStrProperty*>(property)->SetPropertyValue(address, FString(converted.c_str())); return true;
    }
    if (property->IsA<FTextProperty>() && (value.kind == RM_STRING || value.kind == RM_TEXT) && value.data) {
        const auto* chars = static_cast<const char*>(value.data);
        std::string source(chars, value.len);
        FString engine_string(wide(source.c_str()).c_str());
        FText engine_text(std::move(engine_string));
        static_cast<FTextProperty*>(property)->SetPropertyValue(address, engine_text); return true;
    }
    if (property->IsA<FNameProperty>() &&
        (value.kind == RM_NAME || value.kind == RM_STRING || value.kind == RM_TEXT) && value.data) {
        const auto* chars = static_cast<const char*>(value.data);
        std::string source(chars, value.len);
        const auto converted = wide(source.c_str());
        if (converted.empty() && !source.empty()) return false;
        static_cast<FNameProperty*>(property)->SetPropertyValue(address, FName(converted, FNAME_Add));
        return true;
    }
    // Struct payloads are accepted only when caller supplied the exact UE
    // property size.  Object/string values never take this raw-copy path.
    if (property->IsA<FStructProperty>() && value.data && value.len == static_cast<std::size_t>(property->GetSize())) {
        std::memcpy(address, value.data, value.len); return true;
    }
    return false;
}

bool copy_complete_value(FProperty* destination, void* destination_address, FProperty* source, void* source_address) {
    if (!destination || !destination_address || !source || !source_address || destination->GetSize() != source->GetSize()) return false;
    if (destination->IsA<FStructProperty>() && source->IsA<FStructProperty>()) {
        if (static_cast<FStructProperty*>(destination)->GetStruct() != static_cast<FStructProperty*>(source)->GetStruct()) return false;
    } else if (!((destination->IsA<FObjectProperty>() && source->IsA<FObjectProperty>()) ||
                 (destination->IsA<FStrProperty>() && source->IsA<FStrProperty>()) ||
                 (destination->IsA<FTextProperty>() && source->IsA<FTextProperty>()) ||
                 (destination->IsA<FNameProperty>() && source->IsA<FNameProperty>()) ||
                 (destination->IsA<FBoolProperty>() && source->IsA<FBoolProperty>()) ||
                 (destination->IsA<FIntProperty>() && source->IsA<FIntProperty>()) ||
                 (destination->IsA<FUInt32Property>() && source->IsA<FUInt32Property>()) ||
                 (destination->IsA<FByteProperty>() && source->IsA<FByteProperty>()))) return false;
    destination->CopyCompleteValue(destination_address, source_address);
    return true;
}

bool read_value(FProperty* property, void* address, RmValue* out, char* text, std::size_t cap) {
    if (!property || !address || !out) return false;
    // Rust supplies data/len as writable blob capacity. Keep that contract
    // while clearing scalar result fields.
    const void* output_data = out->data;
    const std::size_t output_capacity = out->len;
    *out = {};
    out->data = output_data;
    out->len = output_capacity;
    if (property->IsA<FObjectProperty>()) {
        out->kind = RM_OBJECT;
        out->object = retain(static_cast<FObjectProperty*>(property)->GetObjectPropertyValue(address));
        return true;
    }
    if (property->IsA<FBoolProperty>()) { out->kind = RM_BOOL; out->number = static_cast<FBoolProperty*>(property)->GetPropertyValue(address); return true; }
    if (property->IsA<FIntProperty>()) { out->kind = RM_I32; out->number = static_cast<FIntProperty*>(property)->GetPropertyValue(address); return true; }
    if (property->IsA<FUInt32Property>()) { out->kind = RM_U32; out->number = static_cast<FUInt32Property*>(property)->GetPropertyValue(address); return true; }
    if (property->IsA<FByteProperty>()) { out->kind = RM_U32; out->number = static_cast<FByteProperty*>(property)->GetPropertyValue(address); return true; }
    if (property->IsA<FEnumProperty>()) {
        auto* numeric = static_cast<FEnumProperty*>(property)->GetUnderlyingProperty();
        if (!numeric || !numeric->IsInteger()) return false;
        out->kind = RM_U32; out->number = static_cast<double>(numeric->GetUnsignedIntPropertyValue(address)); return true;
    }
    if (property->IsA<FFloatProperty>()) { out->kind = RM_F32; out->number = static_cast<FFloatProperty*>(property)->GetPropertyValue(address); return true; }
    if (property->IsA<FDoubleProperty>()) { out->kind = RM_F32; out->number = static_cast<FDoubleProperty*>(property)->GetPropertyValue(address); return true; }
    if (property->IsA<FStrProperty>()) {
        const FString& string = static_cast<FStrProperty*>(property)->GetPropertyValue(address);
        out->kind = RM_STRING; return utf8(string.GetCharArray() ? string.GetCharArray() : L"", text, cap);
    }
    if (property->IsA<FTextProperty>()) {
        const FText& engine_text = static_cast<FTextProperty*>(property)->GetPropertyValue(address);
        out->kind = RM_TEXT; return utf8(engine_text.ToString(), text, cap);
    }
    if (property->IsA<FNameProperty>()) {
        const FName& name = static_cast<FNameProperty*>(property)->GetPropertyValue(address);
        out->kind = RM_NAME; return utf8(name.ToString(), text, cap);
    }
    if (property->IsA<FStructProperty>()) {
        if (!out->data || out->len < static_cast<std::size_t>(property->GetSize())) return false;
        std::memcpy(const_cast<void*>(out->data), address, static_cast<std::size_t>(property->GetSize()));
        const auto* struct_property = static_cast<FStructProperty*>(property);
        const auto struct_name = struct_property->GetStruct() ? struct_property->GetStruct()->GetName() : L"";
        out->kind = struct_name == L"Vector2D" ? RM_VEC2 :
                    struct_name == L"Vector" ? RM_VEC3 :
                    struct_name == L"Rotator" ? RM_ROT3 :
                    (struct_name == L"LinearColor" || struct_name == L"Color") ? RM_COLOR4 :
                    struct_name == L"Margin" ? RM_MARGIN4 :
                    struct_name == L"IntVector" ? RM_INTVEC3 : RM_BLOB;
        out->len = static_cast<std::size_t>(property->GetSize()); return true;
    }
    return false;
}

struct HookEntry {
    CheckedWeakObject function{};
    std::uintptr_t function_address{};
    UnrealScriptFunction original{};
    bool wake_after{};
};
void fault_once();
void tick_from_game_thread(bool wake = false);
std::mutex g_hook_lock;
std::vector<HookEntry> g_function_hooks;

struct ScriptGuardEntry {
    CheckedWeakObject function{};
    std::uintptr_t address{};
};
// This registry is populated and inspected only on the game thread. It is
// separate from the native FuncPtr hooks because the Blueprint VM can call
// script functions directly without going through that pointer.
std::vector<ScriptGuardEntry> g_script_guards;

void guard_script_call_impl(UObject* context, FFrame& stack) {
    const bool dispatch = g_events.load(std::memory_order_relaxed);
    const bool faulted = g_faulted.load(std::memory_order_relaxed);
    if ((!dispatch && !faulted) || !on_game_thread() || g_script_guards.empty()) return;
    auto* function = stack.Node();
    const auto address = reinterpret_cast<std::uintptr_t>(function);
    const auto found = std::find_if(g_script_guards.begin(), g_script_guards.end(), [address](const auto& entry) {
        return entry.address == address;
    });
    if (found == g_script_guards.end() || found->function.Get() != function || !safe_object(context)) return;
    // Only registered void script functions with a real script frame can be
    // short-circuited. This substitutes an immediate return for this frame;
    // the UFunction's bytecode stays intact for later calls and singleplayer.
    const auto& code = function->GetScript();
    if (code.Num() == 0 || stack.Code() != code.GetData()) return;
    bool suppress = faulted;
    if (!faulted) {
        const auto name = narrow(function->GetName());
        if (!safe_rust_event(retain(context), name.c_str(), true, &suppress)) {
            suppress = true;
            fault_once();
        }
    }
    if (suppress) {
        static std::uint8_t return_void[]{EX_Return, EX_Nothing, EX_EndOfScript};
        if (Version::IsBelow(5, 1)) {
            reinterpret_cast<FFrame_50_AndBelow*>(&stack)->Code = return_void;
        } else {
            reinterpret_cast<FFrame_51_AndAbove*>(&stack)->Code = return_void;
        }
    }
}

void guard_script_call(UObject* context, FFrame& stack) {
    __try { guard_script_call_impl(context, stack); }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); }
}

void hook_dispatch(UObject* context, FFrame& stack, void* result) {
    UFunction* function = stack.CurrentNativeFunction();
    if (!function) function = stack.Node();
    UnrealScriptFunction original{};
    bool wake_after{};
    {
        std::scoped_lock lock(g_hook_lock);
        const auto entry = std::find_if(g_function_hooks.begin(), g_function_hooks.end(), [function](const HookEntry& candidate) {
            // Dispatch must still forward the original on worker threads.
            // This is an equality key only; no stored UObject is dereferenced.
            return candidate.function_address == reinterpret_cast<std::uintptr_t>(function);
        });
        if (entry == g_function_hooks.end()) return;
        original = entry->original;
        wake_after = entry->wake_after;
    }
    bool suppress = false;
    if (g_events.load() &&
        GetCurrentThreadId() == g_game_thread_id.load() && safe_object(context) && function) {
        const auto name = function->GetName();
        std::string utf8_name = narrow(name);
        if (!safe_rust_event(retain(context), utf8_name.c_str(), false, &suppress)) fault_once();
    }
    if (!suppress && original) original(context, stack, result);
    if (wake_after) tick_from_game_thread(true);
}

// 0 = fault/retry, 1 = restored or dead/remove, 2 = safely chained/retain.
int restore_one_hook_impl(const HookEntry* entry) {
    UObject* object = entry->function.Get();
    if (!safe_object(object) || !object->IsA<UFunction>() || !entry->original) return 1;
    auto* function = static_cast<UFunction*>(object);
    // Another mod may have chained our pinned trampoline. Preserve its
    // original dispatch entry rather than overwriting that mod's callback.
    if (function->GetFuncPtr() != &hook_dispatch) return 2;
    function->SetFuncPtr(entry->original);
    return 1;
}

int restore_one_hook(const HookEntry* entry) {
    __try { return restore_one_hook_impl(entry); }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}

bool restore_function_hooks() {
    std::scoped_lock lock(g_hook_lock);
    bool complete = true;
    std::erase_if(g_function_hooks, [&complete](const HookEntry& entry) {
        const int result = restore_one_hook(&entry);
        if (result == 0) complete = false;
        return result == 1;
    });
    return complete;
}

bool cleanup_from_game_thread() {
    __try {
        release_all_frames();
        g_script_guards.clear();
        return restore_function_hooks();
    } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}

void fault_once() {
    if (!g_faulted.exchange(true)) {
        RC::Output::send(STR("[RunwayMP] Native bridge fault (pid {}); synchronization stopped. Restart Neodash.\n"), GetCurrentProcessId());
        g_events.store(false);
        safe_rust_fault();
    }
}

void tick_from_game_thread(bool wake) {
    if (!g_active.load()) return;
    const DWORD game_thread = g_game_thread_id.load();
    if (!game_thread || GetCurrentThreadId() != game_thread) return;
    const bool uninstall_requested = g_uninstall_cleanup_requested.load();
    // A native fault gets one final game-thread turn so Rust can disconnect
    // and drop UObject-backed state. Ordinary post-fault ticks stay stopped,
    // but an explicit worker-thread uninstall must still drive Rust's
    // game-thread shutdown and release the pinned bridge resources.
    if (g_faulted.load() && g_fault_cleanup_dispatched.exchange(true) && !uninstall_requested) return;
    static thread_local bool in_tick = false;
    static thread_local auto last = std::chrono::steady_clock::time_point{};
    if (in_tick) return;
    const auto now = std::chrono::steady_clock::now();
    if (!wake && now - last < std::chrono::milliseconds(16)) return;
    last = now;
    in_tick = true;
    struct Reset { bool& value; ~Reset() { value = false; } } reset{in_tick};
    const auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(now.time_since_epoch()).count();
    if (!safe_rust_tick(static_cast<std::uint64_t>(ms))) { fault_once(); return; }
    const bool shutdown_complete = runwaymp_shutdown_complete();
    if (uninstall_requested && shutdown_complete) {
        // This is the only place uninstall touches reflected state. UE4SS
        // calls rm_uninstall from a worker, so hooks and parameter buffers
        // must be restored/destroyed from this captured game thread.
        if (!cleanup_from_game_thread()) return;
        g_uninstall_cleanup_complete.store(true);
        g_active.store(false);
    }
}

class BridgeMod final : public RC::CppUserModBase {
public:
    BridgeMod() {
        ModName = STR("RunwayMP");
        ModVersion = STR("rust");
        ModDescription = STR("RunwayMP Rust client bridge");
        ModAuthors = STR("Antigravity");
#ifdef RUNWAYMP_DEV_TOOLS
        if (runwaymp_debug_tab_enabled()) {
            register_tab(STR("RunwayMP Dev"), [](auto*) {
                if (g_active.load()) runwaymp_debug_tab();
            });
        }
#endif
    }
    void on_unreal_init() override {
        bool expected = false;
        if (!g_hooks_registered.compare_exchange_strong(expected, true)) return;
        UObjectArray::AddUObjectDeleteListener(&g_object_delete_listener);
        g_handle_registry_alive.store(true);
        RC::Output::send(STR("[RunwayMP] Unreal initialized; registering game-thread driver (pid {}).\n"), GetCurrentProcessId());
        Hook::RegisterBeginPlayPostCallback([](auto*) {
            DWORD none{};
            if (g_game_thread_id.compare_exchange_strong(none, GetCurrentThreadId())) {
                RC::Output::send(STR("[RunwayMP] Game thread captured from BeginPlay (pid {}).\n"), GetCurrentProcessId());
            }
            tick_from_game_thread();
        });
        // Only exact registered functions reach Rust for event policy. The
        // global ProcessEvent callback only drives the game-thread tick.
        Hook::RegisterProcessEventPostCallback([](auto*, auto*, void*) { tick_from_game_thread(); });
        Hook::RegisterProcessLocalScriptFunctionPreCallback([](auto* context, auto& stack, void*) {
            guard_script_call(context, stack);
        });
        Hook::RegisterAActorTickPostCallback([](auto*, float) {
            DWORD none{};
            if (g_game_thread_id.compare_exchange_strong(none, GetCurrentThreadId())) {
                RC::Output::send(STR("[RunwayMP] Game thread captured from actor tick (pid {}).\n"), GetCurrentProcessId());
            }
            tick_from_game_thread();
        });
        // v3.0.1 registration only appends a callback. Its runtime leaves
        // bHookAActorTick disabled, so activate the matching SDK detour after
        // registering the callback. This also recovers a missed BeginPlay.
        if (!Hook::StaticStorage::AActorTickDetour) HookAActorTick();
        RC::Output::send(STR("[RunwayMP] Actor-tick detour {} (pid {}).\n"),
                         Hook::StaticStorage::AActorTickDetour ? STR("present; awaiting callback") : STR("unavailable"), GetCurrentProcessId());
    }
    void on_update() override {} // UE4SS worker thread: never touch Unreal here.
};
} // namespace

void* rm_start_impl() {
    g_faulted.store(false);
    g_fault_cleanup_dispatched.store(false);
    g_uninstall_cleanup_requested.store(false);
    g_uninstall_cleanup_complete.store(false);
    g_game_thread_id.store(0);
    g_active.store(true);
    g_events.store(true);
    RC::Output::send(STR("[RunwayMP] Rust ABI bridge loaded (pid {}).\n"), GetCurrentProcessId());
    // UE4SS v3 global callbacks cannot be unregistered.  Keep this image
    // resident for the game process so their trampoline targets never dangle.
    HMODULE module{};
    GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                       reinterpret_cast<LPCWSTR>(&rm_start), &module);
    return new BridgeMod();
}

void rm_uninstall_impl(void* mod) {
    g_events.store(false);
    safe_rust_shutdown();
    g_uninstall_cleanup_requested.store(true);
    // shutdown is requested from a UE4SS worker-safe lifecycle call.  The
    // global game-thread driver performs all reflected cleanup on its next
    // turn. Bound the wait so an absent game thread cannot stall unload. The
    // image remains pinned and dormant trampolines still forward originals.
    for (int i = 0; i != 50 && !g_uninstall_cleanup_complete.load(); ++i) Sleep(10);
    delete static_cast<BridgeMod*>(mod);
}

std::uint64_t rm_find_first_impl(const char* class_name) {
    const auto name = wide(class_name);
    UObject* object = name.empty() ? nullptr : UObjectGlobals::FindFirstOf(name);
    if (!safe_object(object) || object->HasAnyFlags(RF_ClassDefaultObject)) return 0;
    return retain(object);
}

std::uint64_t rm_find_impl(const char* object_name) {
    const auto name = wide(object_name);
    if (name.empty()) return 0;
    // Fully qualified paths let v3.0.1 use its deletion-aware object cache
    // and filter by package before constructing names on a cache miss.
    auto* outer = name.starts_with(L"/") && name.find(L'.') != std::wstring::npos
        ? nullptr : reinterpret_cast<UObject*>(UObjectGlobals::ANY_PACKAGE);
    return retain(UObjectGlobals::FindObject(nullptr, outer, name.c_str()));
}

std::uint64_t rm_load_asset_impl(const char* object_path) {
    const auto name = wide(object_path);
    if (name.empty() || !name.starts_with(L"/Game/")) return 0;
    auto* registry = static_cast<UAssetRegistry*>(UAssetRegistryHelpers::GetAssetRegistry().ObjectPointer);
    if (!safe_object(registry)) return 0;
    auto asset = registry->GetAssetByObjectPath(FName{name.c_str(), FNAME_Add});
    if (!asset.ObjectPath().GetComparisonIndex()) return 0;
    return retain(UAssetRegistryHelpers::GetAsset(asset));
}

bool rm_valid_impl(std::uint64_t handle) { return resolve(handle) != nullptr; }
void rm_release_impl(std::uint64_t handle) {
    // Object is a Copy, borrowed weak handle. Releasing one copy must never
    // invalidate another copy held by Rust. Stale weak entries are reclaimed
    // safely when observed/replaced by retain(), with a new generation.
    (void)handle;
}

bool rm_read_impl(std::uint64_t handle, const char* property_path, RmValue* out, char* text, std::size_t cap) {
    __try {
        UObject* object = resolve(handle);
        if (!safe_object(object)) return false;
        PropertyRef ref{};
        if (!resolve_property(object, property_path, ref)) {
            report_property_issue(object, property_path, STR("not found"));
            return false;
        }
        const bool ok = read_value(ref.property, ref.address, out, text, cap);
        if (!ok) report_property_issue(object, property_path, STR("unsupported value"));
        else if (out && out->kind == RM_OBJECT && !out->object) {
            report_property_issue(object, property_path, STR("null or expired object"));
        }
        return ok;
    }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}

bool rm_write_impl(std::uint64_t handle, const char* property_path, const RmValue* value) {
    __try { PropertyRef ref{}; return value && resolve_property(resolve(handle), property_path, ref) && write_value(ref.property, ref.address, *value); }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}

bool rm_invoke_impl(std::uint64_t handle, const char* function_name, const RmArg* args, std::size_t count,
                          const char* result_path, RmValue* out, char* text, std::size_t cap) {
    UObject* object = resolve(handle);
        const auto function_wide = wide(function_name);
        if (!safe_object(object) || function_wide.empty()) return false;
        UFunction* function = object->GetFunctionByNameInChain(function_wide.c_str());
        if (!function) return false;
        std::vector<std::byte> storage(function->GetParmsSize());
        for (FProperty* property : function->ForEachProperty()) {
            if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->InitializeValue(storage.data() + property->GetOffset_Internal());
        }
        bool ok = true;
        for (std::size_t i = 0; i < count && ok; ++i) {
            FProperty* property = nullptr;
            if (!args[i].name || !*args[i].name) {
                // Some native Blueprint wrappers expose a single unnamed
                // argument. Resolve it only when reflection proves there is
                // exactly one non-return parameter; ambiguity is a hard fail.
                if (count != 1) { ok = false; break; }
                for (FProperty* candidate : function->ForEachProperty()) {
                    if (!candidate || !candidate->HasAnyPropertyFlags(CPF_Parm) ||
                        candidate->HasAnyPropertyFlags(CPF_ReturnParm)) continue;
                    if (property) { ok = false; break; }
                    property = candidate;
                }
            } else {
                PropertyRef argument{};
                if (resolve_parameter_path(function, storage.data(), args[i].name, true, argument)) {
                    property = argument.property;
                    // The setter must target the final nested/array field, not
                    // the top-level function parameter container.
                    ok = write_value(property, argument.address, args[i].value);
                    continue;
                }
            }
            if (!property || !property->HasAnyPropertyFlags(CPF_Parm)) { ok = false; break; }
            ok = write_value(property, storage.data() + property->GetOffset_Internal(), args[i].value);
        }
        if (ok) object->ProcessEvent(function, storage.data());
        if (ok && out) {
            if (!result_path || !*result_path) {
                *out = {};
            } else {
                PropertyRef result{};
                ok = resolve_parameter_path(function, storage.data(), result_path, false, result) &&
                     read_value(result.property, result.address, out, text, cap);
            }
        }
        for (FProperty* property : function->ForEachProperty()) {
            if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->DestroyValue(storage.data() + property->GetOffset_Internal());
        }
    return ok;
}

bool rm_invoke_multi_impl(std::uint64_t handle, const char* function_name, const RmArg* args, std::size_t count,
                          RmOutput* outputs, std::size_t output_count) {
    if (output_count > 8 || (output_count && !outputs)) return false;
    UObject* object = resolve(handle);
    const auto function_wide = wide(function_name);
    if (!safe_object(object) || function_wide.empty()) return false;
    UFunction* function = object->GetFunctionByNameInChain(function_wide.c_str());
    if (!function) return false;
    std::vector<std::byte> storage(function->GetParmsSize());
    for (FProperty* property : function->ForEachProperty()) {
        if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->InitializeValue(storage.data() + property->GetOffset_Internal());
    }
    bool ok = true;
    for (std::size_t i = 0; i < count && ok; ++i) {
        if (!args || !args[i].name || !*args[i].name) { ok = false; break; }
        PropertyRef argument{};
        if (!resolve_parameter_path(function, storage.data(), args[i].name, true, argument)) { ok = false; break; }
        ok = write_value(argument.property, argument.address, args[i].value);
    }
    if (ok) object->ProcessEvent(function, storage.data());
    for (std::size_t i = 0; i < output_count && ok; ++i) {
        if (!outputs[i].name || !outputs[i].value) { ok = false; break; }
        PropertyRef output{};
        if (!*outputs[i].name) {
            FProperty* returned = function->GetReturnProperty();
            output = {returned, returned ? storage.data() + returned->GetOffset_Internal() : nullptr};
        } else {
            ok = resolve_parameter_path(function, storage.data(), outputs[i].name, false, output);
        }
        ok = ok && output.property && read_value(output.property, output.address, outputs[i].value, outputs[i].text, outputs[i].cap);
    }
    for (FProperty* property : function->ForEachProperty()) {
        if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->DestroyValue(storage.data() + property->GetOffset_Internal());
    }
    return ok;
}

std::uint64_t rm_prepare_impl(std::uint64_t handle, const char* function_name) {
    if (!on_game_thread()) return 0;
    UObject* object = resolve(handle);
    const auto name = wide(function_name);
    if (!safe_object(object) || name.empty()) return 0;
    UFunction* function = object->GetFunctionByNameInChain(name.c_str());
    if (!function) return 0;
    auto frame = std::make_shared<CallFrame>();
    frame->target = object;
    frame->function = function;
    frame->params.resize(function->GetParmsSize());
    for (FProperty* property : function->ForEachProperty()) {
        if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->InitializeValue(frame->params.data() + property->GetOffset_Internal());
    }
    auto id = g_next_frame.fetch_add(1);
    if (!id) id = g_next_frame.fetch_add(1);
    std::scoped_lock lock(g_frames_lock);
    g_frames.emplace(id, std::move(frame));
    return id;
}
bool rm_param_write_impl(std::uint64_t frame_id, const char* property_path, const RmValue* value) {
    if (!on_game_thread() || !value) return false;
    std::scoped_lock lock(g_frames_lock);
    const auto it = g_frames.find(frame_id);
    if (it == g_frames.end()) return false;
    UFunction* function = static_cast<UFunction*>(it->second->function.Get());
    if (!function) return false;
    PropertyRef destination{};
    return resolve_parameter_path(function, it->second->params.data(), property_path, true, destination) &&
           write_value(destination.property, destination.address, *value);
}
bool rm_param_copy_impl(std::uint64_t destination_id, const char* destination_path, std::uint64_t source_id, const char* source_path) {
    if (!on_game_thread()) return false;
    std::scoped_lock lock(g_frames_lock);
    const auto destination = g_frames.find(destination_id);
    const auto source = g_frames.find(source_id);
    if (destination == g_frames.end() || source == g_frames.end()) return false;
    UFunction* destination_function = static_cast<UFunction*>(destination->second->function.Get());
    UFunction* source_function = static_cast<UFunction*>(source->second->function.Get());
    if (!destination_function || !source_function) return false;
    PropertyRef destination_ref{}, source_ref{};
    return resolve_parameter_path(destination_function, destination->second->params.data(), destination_path, true, destination_ref) &&
           resolve_parameter_path(source_function, source->second->params.data(), source_path, false, source_ref) &&
           copy_complete_value(destination_ref.property, destination_ref.address, source_ref.property, source_ref.address);
}
bool rm_call_impl(std::uint64_t frame_id) {
    if (!on_game_thread()) return false;
    std::shared_ptr<CallFrame> frame;
    UObject* target{};
    UFunction* function{};
    {
        std::scoped_lock lock(g_frames_lock);
        const auto it = g_frames.find(frame_id);
        if (it == g_frames.end() || it->second->in_call) return false;
        frame = it->second;
        target = frame->target.Get();
        function = static_cast<UFunction*>(frame->function.Get());
    }
    if (!safe_object(target) || !function) return false;
    {
        std::scoped_lock lock(g_frames_lock);
        // All frame operations are game-thread-only. Nothing can release this
        // frame between the lookup above and this marker without re-entering
        // from ProcessEvent, which has not started yet.
        frame->in_call = true;
    }
    const bool called = safe_process_event(target, function, frame->params.data());
    bool destroy = false;
    {
        std::scoped_lock lock(g_frames_lock);
        frame->in_call = false;
        if (frame->release_requested) {
            g_frames.erase(frame_id);
            destroy = true;
        }
    }
    if (destroy) {
        for (FProperty* property : function->ForEachProperty()) {
            if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->DestroyValue(frame->params.data() + property->GetOffset_Internal());
        }
    }
    if (!called) fault_once();
    return called;
}
bool rm_param_read_impl(std::uint64_t frame_id, const char* property_path, RmValue* out, char* text, std::size_t cap) {
    if (!on_game_thread()) return false;
    std::scoped_lock lock(g_frames_lock);
    const auto it = g_frames.find(frame_id);
    if (it == g_frames.end()) return false;
    UFunction* function = static_cast<UFunction*>(it->second->function.Get());
    PropertyRef source{};
    return function && resolve_parameter_path(function, it->second->params.data(), property_path, false, source) &&
           read_value(source.property, source.address, out, text, cap);
}
void rm_frame_release_impl(std::uint64_t frame_id) {
    if (!on_game_thread()) return;
    std::shared_ptr<CallFrame> frame;
    {
        std::scoped_lock lock(g_frames_lock);
        const auto it = g_frames.find(frame_id);
        if (it == g_frames.end()) return;
        if (it->second->in_call) {
            it->second->release_requested = true;
            return;
        }
        frame = std::move(it->second);
        g_frames.erase(it);
    }
    UFunction* function = static_cast<UFunction*>(frame->function.Get());
    if (!function) return;
    for (FProperty* property : function->ForEachProperty()) {
        if (property && property->HasAnyPropertyFlags(CPF_Parm)) property->DestroyValue(frame->params.data() + property->GetOffset_Internal());
    }
}
void release_all_frames() {
    if (!on_game_thread()) return;
    std::vector<std::uint64_t> ids;
    {
        std::scoped_lock lock(g_frames_lock);
        ids.reserve(g_frames.size());
        for (const auto& [id, _] : g_frames) ids.push_back(id);
    }
    for (const auto id : ids) rm_frame_release_impl(id);
}

std::uint64_t rm_new_object_impl(std::uint64_t class_handle, std::uint64_t outer_handle) {
        UObject* class_object = resolve(class_handle);
        if (!safe_object(class_object) || !class_object->IsA<UClass>()) return 0;
        auto* type = static_cast<UClass*>(class_object);
        // UE4SS v3.0.1's NewObject helper instantiates an unavailable one-arg
        // FStaticConstructObjectParameters constructor.  Use its supported
        // two-argument form directly.
        FStaticConstructObjectParameters parameters{type, resolve(outer_handle)};
        return retain(UObjectGlobals::StaticConstructObject(parameters));
}

std::uint64_t rm_spawn_impl(std::uint64_t class_handle, std::uint64_t world_handle, const float* pos3, const float* rot3) {
    UObject* class_object = resolve(class_handle);
    UObject* world_object = resolve(world_handle);
    if (!safe_object(class_object) || !class_object->IsA<UClass>() ||
        !safe_object(world_object) || !world_object->IsA<UWorld>() || !pos3 || !rot3) return 0;
    auto* type = static_cast<UClass*>(class_object);
    auto* world = static_cast<UWorld*>(world_object);
    const FTransform transform{FRotator{rot3[0], rot3[1], rot3[2]}.Quaternion(),
                               FVector{pos3[0], pos3[1], pos3[2]}, FVector{1.f, 1.f, 1.f}};
    auto* library = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/Engine.Default__GameplayStatics"));
    if (!safe_object(library)) return 0;
    auto* begin = library->GetFunctionByNameInChain(STR("BeginDeferredActorSpawnFromClass"));
    auto* finish = library ? library->GetFunctionByNameInChain(STR("FinishSpawningActor")) : nullptr;
    if (!begin || !finish) return 0;
    // Use the installed UE4.26 reflection layout for both calls. This avoids
    // depending on the SDK's optional native GameplayStatics function cache.
    struct BeginParams {
        UWorld* WorldContextObject{};
        UClass* ActorClass{};
        FTransform_AsPre500 SpawnTransform{};
        ESpawnActorCollisionHandlingMethod CollisionHandlingOverride{};
        AActor* Owner{};
        AActor* ReturnValue{};
    } begin_params{};
    static_assert(offsetof(BeginParams, SpawnTransform) == 0x10);
    static_assert(offsetof(BeginParams, CollisionHandlingOverride) == 0x40);
    static_assert(offsetof(BeginParams, ReturnValue) == 0x50);
    begin_params.WorldContextObject = world;
    begin_params.ActorClass = type;
    begin_params.SpawnTransform = transform;
    begin_params.CollisionHandlingOverride = ESpawnActorCollisionHandlingMethod::AlwaysSpawn;
    if (!safe_process_event(library, begin, &begin_params) || !safe_object(begin_params.ReturnValue)) return 0;
    auto* actor = begin_params.ReturnValue;
    struct FinishParams {
        AActor* Actor{};
        FTransform_AsPre500 SpawnTransform{};
        AActor* ReturnValue{};
    } params{};
    static_assert(offsetof(FinishParams, SpawnTransform) == 0x10);
    static_assert(offsetof(FinishParams, ReturnValue) == 0x40);
    params.Actor = actor;
    params.SpawnTransform = transform;
    if (!safe_process_event(library, finish, &params) || !safe_object(params.ReturnValue)) {
        safe_destroy_actor(actor);
        return 0;
    }
    return retain(params.ReturnValue);
}

bool rm_name_impl(std::uint64_t handle, bool full, char* text, std::size_t cap) {
    auto* object = resolve(handle); return object && utf8(full ? object->GetFullName() : object->GetName(), text, cap);
}
std::uint64_t rm_world_impl(std::uint64_t context_handle) {
    __try { auto* context = resolve(context_handle); return context ? retain(context->GetWorld()) : 0; }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
std::uint64_t rm_class_impl(std::uint64_t handle) {
    __try { auto* object = resolve(handle); return object ? retain(object->GetClassPrivate()) : 0; }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
std::size_t rm_array_len_impl(std::uint64_t handle, const char* property_path) {
    PropertyRef ref{};
        if (!resolve_property(resolve(handle), property_path, ref) || !ref.property->IsA<FArrayProperty>()) return 0;
        auto* array = static_cast<FScriptArray*>(ref.address);
    return static_cast<std::size_t>(array->Num());
}
std::uint64_t rm_array_object_impl(std::uint64_t handle, const char* property_path, std::size_t index) {
    PropertyRef ref{};
        if (!resolve_property(resolve(handle), property_path, ref) || !ref.property->IsA<FArrayProperty>()) return 0;
        auto* array_property = static_cast<FArrayProperty*>(ref.property);
        if (!array_property->GetInner()->IsA<FObjectProperty>()) return 0;
        auto* array = static_cast<FScriptArray*>(ref.address);
        if (index > static_cast<std::size_t>(INT32_MAX) || !array->IsValidIndex(static_cast<int32>(index))) return 0;
        auto* element = static_cast<std::byte*>(array->GetData()) + index * array_property->GetInner()->GetElementSize();
    return retain(static_cast<FObjectProperty*>(array_property->GetInner())->GetObjectPropertyValue(element));
}
bool rm_array_f32_read_impl(std::uint64_t handle, const char* property_path, float* values, std::size_t* in_out_len) {
    constexpr std::size_t max_float_elements = 512;
    if (!values || !in_out_len || *in_out_len > max_float_elements) return false;
    PropertyRef ref{};
    if (!resolve_property(resolve(handle), property_path, ref) || !ref.property->IsA<FArrayProperty>()) return false;
    auto* property = static_cast<FArrayProperty*>(ref.property);
    if (!property->GetInner()->IsA<FFloatProperty>()) return false;
    auto* array = static_cast<FScriptArray*>(ref.address);
    const auto count = static_cast<std::size_t>(array->Num());
    if (count > max_float_elements || *in_out_len < count) return false;
    if (!count) { *in_out_len = 0; return true; }
    auto* data = static_cast<float*>(array->GetData());
    std::memcpy(values, data, count * sizeof(float));
    *in_out_len = count;
    return true;
}
bool rm_array_f32_write_impl(std::uint64_t handle, const char* property_path, const float* values, std::size_t len) {
    if (!values || len > 512) return false;
    PropertyRef ref{};
    if (!resolve_property(resolve(handle), property_path, ref) || !ref.property->IsA<FArrayProperty>()) return false;
    auto* property = static_cast<FArrayProperty*>(ref.property);
    if (!property->GetInner()->IsA<FFloatProperty>()) return false;
    auto* array = static_cast<FScriptArray*>(ref.address);
    if (len != static_cast<std::size_t>(array->Num())) return false;
    if (!len) return true;
    std::memcpy(array->GetData(), values, len * sizeof(float));
    return true;
}
bool rm_export_text_impl(std::uint64_t handle, const char* property_path, char* text, std::size_t cap) {
    PropertyRef ref{};
        auto* object = resolve(handle);
        if (!resolve_property(object, property_path, ref)) return false;
        FString exported{};
        if (!ref.property->ExportText_Direct(exported, ref.address, nullptr, object, 0)) return false;
    return utf8(exported.GetCharArray() ? exported.GetCharArray() : L"", text, cap);
}
void rm_log_impl(const char* message) {
    if (!message) return;
    RC::Output::send(STR("[RunwayMP] {}\n"), wide(message));
}

bool rm_hook_impl(const char* class_name, const char* function_name, bool wake_after, bool script_guard = false) {
    const auto class_path = wide(class_name);
        const auto function_wide = wide(function_name);
        if (class_path.empty() || function_wide.empty()) return false;
        auto* object = UObjectGlobals::FindObject(nullptr, nullptr, class_path.c_str());
        if (!safe_object(object) || !object->IsA<UClass>()) return false;
        const FName function_key{function_wide.c_str()};
        UFunction* function = nullptr;
        for (auto* candidate : static_cast<UClass*>(object)->ForEachFunction()) {
            if (candidate->GetNamePrivate().Equals(function_key)) {
                function = candidate;
                break;
            }
        }
        if (!function) return false;
        if (script_guard) {
            if (!Hook::StaticStorage::ProcessLocalScriptFunctionDetour || function->GetScript().Num() == 0 || function->GetReturnProperty()) return false;
            const auto address = reinterpret_cast<std::uintptr_t>(function);
            const auto existing = std::find_if(g_script_guards.begin(), g_script_guards.end(), [address](const auto& entry) {
                return entry.address == address;
            });
            if (existing != g_script_guards.end() && existing->function.Get() == function) return true;
            ScriptGuardEntry entry{};
            entry.address = address;
            entry.function = function;
            if (entry.function.Get() != function) return false;
            if (existing == g_script_guards.end()) g_script_guards.push_back(entry);
            else *existing = entry;
            return true;
        }
        std::scoped_lock lock(g_hook_lock);
        const auto existing = std::find_if(g_function_hooks.begin(), g_function_hooks.end(), [function](const HookEntry& entry) {
            return entry.function.Get() == function;
        });
        if (existing != g_function_hooks.end()) return true;
        // A newly allocated function can reuse a deleted function's address.
        // Replace that stale dispatch key before installing its new original.
        std::erase_if(g_function_hooks, [function](const HookEntry& entry) {
            return entry.function_address == reinterpret_cast<std::uintptr_t>(function);
        });
        const UnrealScriptFunction original = function->GetFuncPtr();
        if (!original || original == &hook_dispatch) return false;
        HookEntry entry{};
        entry.function = function;
        if (entry.function.Get() != function) return false;
        entry.function_address = reinterpret_cast<std::uintptr_t>(function);
        entry.original = original;
        entry.wake_after = wake_after;
        g_function_hooks.push_back(entry);
        function->SetFuncPtr(&hook_dispatch);
    return true;
}

void rm_unhook_all_impl() {
    // Do not dereference a UFunction from an arbitrary Rust/UE4SS worker.
    // Uninstall defers restoration to tick_from_game_thread; callers outside
    // that lifecycle simply make the pinned trampolines inert.
    g_events.store(false);
    if (on_game_thread()) {
        g_script_guards.clear();
        restore_function_hooks();
    }
}

// Every exported engine entrypoint is a no-unwind SEH leaf.  Implementations
// above may own FString/vector/lock objects; putting __try there would make
// MSVC skip their destructors on an access violation and poison Rust's
// game-thread RefCell state.  Leaves only call an implementation and turn an
// access violation into the single fault/cleanup path.
void* rm_start_cpp_guard() {
    try { return rm_start_impl(); }
    catch (...) { g_active.store(false); g_events.store(false); return nullptr; }
}
extern "C" void* rm_start() {
    __try { return rm_start_cpp_guard(); }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return nullptr; }
}
extern "C" void rm_uninstall(void* mod) {
    __try { rm_uninstall_impl(mod); }
    __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); }
}
extern "C" std::uint64_t rm_find_first(const char* n) {
    if (!on_game_thread()) return 0;
    __try { return rm_find_first_impl(n); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" std::uint64_t rm_find(const char* n) {
    if (!on_game_thread()) return 0;
    __try { return rm_find_impl(n); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" std::uint64_t rm_load_asset(const char* path) {
    if (!on_game_thread()) return 0;
    __try { return rm_load_asset_impl(path); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" bool rm_valid(std::uint64_t h) {
    if (!on_game_thread()) return false;
    __try { return rm_valid_impl(h); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" void rm_release(std::uint64_t h) {
    __try { rm_release_impl(h); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); }
}
extern "C" bool rm_read(std::uint64_t h, const char* p, RmValue* v, char* t, std::size_t c) {
    if (!on_game_thread()) return false;
    __try { return rm_read_impl(h, p, v, t, c); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_write(std::uint64_t h, const char* p, const RmValue* v) {
    if (!on_game_thread()) return false;
    __try { return rm_write_impl(h, p, v); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_invoke(std::uint64_t h, const char* f, const RmArg* a, std::size_t n, const char* r, RmValue* v, char* t, std::size_t c) {
    if (!on_game_thread()) return false;
    __try { return rm_invoke_impl(h, f, a, n, r, v, t, c); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_invoke_multi(std::uint64_t h, const char* f, const RmArg* a, std::size_t n, RmOutput* o, std::size_t c) {
    if (!on_game_thread()) return false;
    __try { return rm_invoke_multi_impl(h, f, a, n, o, c); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" std::uint64_t rm_prepare(std::uint64_t h, const char* f) {
    if (!on_game_thread()) return 0;
    __try { return rm_prepare_impl(h, f); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" bool rm_param_write(std::uint64_t f, const char* p, const RmValue* v) {
    if (!on_game_thread()) return false;
    __try { return rm_param_write_impl(f, p, v); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_param_copy(std::uint64_t d, const char* dp, std::uint64_t s, const char* sp) {
    if (!on_game_thread()) return false;
    __try { return rm_param_copy_impl(d, dp, s, sp); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_call(std::uint64_t f) {
    if (!on_game_thread()) return false;
    __try { return rm_call_impl(f); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_param_read(std::uint64_t f, const char* p, RmValue* v, char* t, std::size_t c) {
    if (!on_game_thread()) return false;
    __try { return rm_param_read_impl(f, p, v, t, c); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" void rm_frame_release(std::uint64_t f) {
    if (!on_game_thread()) return;
    __try { rm_frame_release_impl(f); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); }
}
extern "C" std::uint64_t rm_new_object(std::uint64_t c, std::uint64_t o) {
    if (!on_game_thread()) return 0;
    __try { return rm_new_object_impl(c, o); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" std::uint64_t rm_spawn(std::uint64_t c, std::uint64_t w, const float* p, const float* r) {
    if (!on_game_thread()) return 0;
    __try { return rm_spawn_impl(c, w, p, r); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" bool rm_name(std::uint64_t h, bool f, char* t, std::size_t c) {
    if (!on_game_thread()) return false;
    __try { return rm_name_impl(h, f, t, c); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" std::uint64_t rm_world(std::uint64_t h) {
    if (!on_game_thread()) return 0;
    __try { return rm_world_impl(h); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" std::uint64_t rm_class(std::uint64_t h) {
    if (!on_game_thread()) return 0;
    __try { return rm_class_impl(h); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" std::size_t rm_array_len(std::uint64_t h, const char* p) {
    if (!on_game_thread()) return 0;
    __try { return rm_array_len_impl(h, p); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" std::uint64_t rm_array_object(std::uint64_t h, const char* p, std::size_t i) {
    if (!on_game_thread()) return 0;
    __try { return rm_array_object_impl(h, p, i); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return 0; }
}
extern "C" bool rm_array_f32_read(std::uint64_t h, const char* p, float* v, std::size_t* n) {
    if (!on_game_thread()) return false;
    __try { return rm_array_f32_read_impl(h, p, v, n); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_array_f32_write(std::uint64_t h, const char* p, const float* v, std::size_t n) {
    if (!on_game_thread()) return false;
    __try { return rm_array_f32_write_impl(h, p, v, n); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_export_text(std::uint64_t h, const char* p, char* t, std::size_t c) {
    if (!on_game_thread()) return false;
    __try { return rm_export_text_impl(h, p, t, c); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" void rm_log(const char* m) {
    __try { rm_log_impl(m); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); }
}
extern "C" bool rm_hook(const char* c, const char* f, bool wake_after) {
    if (!on_game_thread()) return false;
    __try { return rm_hook_impl(c, f, wake_after); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" bool rm_guard_script(const char* c, const char* f) {
    if (!on_game_thread()) return false;
    __try { return rm_hook_impl(c, f, false, true); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); return false; }
}
extern "C" void rm_unhook_all() {
    if (!on_game_thread()) return;
    __try { rm_unhook_all_impl(); } __except (EXCEPTION_EXECUTE_HANDLER) { fault_once(); }
}
