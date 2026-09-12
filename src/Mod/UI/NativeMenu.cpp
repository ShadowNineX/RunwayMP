#include "NativeMenu.hpp"

#include <DynamicOutput/DynamicOutput.hpp>
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/FText.hpp>
#include <Unreal/Hooks/Hooks.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include "NativeMenuText.hpp"

#include <windows.h>

#include <algorithm>
#include <chrono>
#include <utility>

namespace {
using namespace RC::Unreal;

constexpr uint64_t DiscoveryPeriod = 45;

// UE 4.26's UMG function ABI uses four floats for FMargin.  Including the
// generated Slate headers alone is unsafe because their generated dependency
// order is incomplete; this scalar parameter is the complete contract here.
struct Margin { float Left{}, Top{}, Right{}, Bottom{}; };

bool Valid(UObject* object)
{
    if (!object) return false;
    constexpr auto dead = static_cast<EObjectFlags>(
        static_cast<uint32_t>(RF_BeginDestroyed) |
        static_cast<uint32_t>(RF_FinishDestroyed));
    return !object->HasAnyFlags(dead);
}

UObject* ObjectProperty(UObject* owner, const wchar_t* name)
{
    if (!Valid(owner)) return nullptr;
    auto property = static_cast<FObjectProperty*>(owner->GetPropertyByNameInChain(name));
    if (!property) return nullptr;
    auto storage = property->ContainerPtrToValuePtr<void>(owner);
    return storage ? property->GetObjectPropertyValue(storage) : nullptr;
}

FArrayProperty* ObjectArrayProperty(UObject* owner, const wchar_t* name)
{
    if (!Valid(owner)) return nullptr;
    auto property = owner->GetPropertyByNameInChain(name);
    if (!property || !property->IsA<FArrayProperty>()) return nullptr;
    auto array = static_cast<FArrayProperty*>(property);
    return array->GetInner() && array->GetInner()->IsA<FObjectProperty>() ? array : nullptr;
}

FScriptArray* HeapObjectArrayStorage(FArrayProperty* property, UObject* owner)
{
    if (!property || !Valid(owner) ||
        !!(property->GetArrayFlags() & EArrayPropertyFlags::UsesMemoryImageAllocator)) return nullptr;
    // The reflected property has already established the array type.  This
    // typed accessor preserves the game's TArray header and allocator; the
    // memory-image variant is rejected because this build does not export its
    // allocator entry point.
    return property->ContainerPtrToValuePtr<FScriptArray>(owner);
}

uint8_t* ObjectArrayElement(FScriptArray* array, int32_t index, int32_t element_size)
{
    if (!array || index < 0 || index >= array->Num() || !array->GetData()) return nullptr;
    return static_cast<uint8_t*>(array->GetData()) + static_cast<size_t>(index) * element_size;
}

// focusableWidget_C owns this TArray<UWidget*>.  Use the reflected property to
// validate the field, then the SDK's typed FScriptArray accessor for mutation.
// This avoids FScriptArrayHelper's unavailable memory-image allocator path.
void RegisterFocusable(UObject* menu, UObject* widget)
{
    auto array_property = ObjectArrayProperty(menu, STR("focusableButtonArray"));
    if (!array_property || !Valid(widget)) return;
    auto storage = HeapObjectArrayStorage(array_property, menu);
    if (!storage) return;
    const auto element_size = array_property->GetInner()->GetElementSize();
    if (element_size <= 0 || storage->Num() < 0 || storage->Num() > 128) return;
    auto inner = static_cast<FObjectProperty*>(array_property->GetInner());
    for (int32_t index = 0; index < storage->Num(); ++index) {
        auto value = ObjectArrayElement(storage, index, element_size);
        if (value && inner->GetObjectPropertyValue(value) == widget) return;
    }
    const auto index = storage->Add(1, element_size, array_property->GetInner()->GetMinAlignment());
    auto value = ObjectArrayElement(storage, index, element_size);
    if (value) inner->SetObjectPropertyValue(value, widget);
}

void UnregisterFocusable(UObject* menu, UObject* widget)
{
    auto array_property = ObjectArrayProperty(menu, STR("focusableButtonArray"));
    if (!array_property || !Valid(widget)) return;
    auto storage = HeapObjectArrayStorage(array_property, menu);
    if (!storage) return;
    const auto element_size = array_property->GetInner()->GetElementSize();
    if (element_size <= 0 || storage->Num() < 0 || storage->Num() > 128) return;
    auto inner = static_cast<FObjectProperty*>(array_property->GetInner());
    bool found = false;
    for (int32_t index = 0; index < storage->Num(); ++index) {
        auto value = ObjectArrayElement(storage, index, element_size);
        if (value && inner->GetObjectPropertyValue(value) == widget) {
            found = true;
            break;
        }
    }
    if (!found) return;

    for (int32_t index = storage->Num() - 1; index >= 0; --index) {
        auto value = ObjectArrayElement(storage, index, element_size);
        if (value && inner->GetObjectPropertyValue(value) == widget) {
            inner->DestroyValue(value);
            storage->Remove(index, 1, element_size, array_property->GetInner()->GetMinAlignment());
        }
    }
}

UObject* LastFocusable(UObject* menu)
{
    auto array_property = ObjectArrayProperty(menu, STR("focusableButtonArray"));
    if (!array_property) return nullptr;
    auto storage = HeapObjectArrayStorage(array_property, menu);
    if (!storage) return nullptr;
    if (storage->Num() <= 0 || storage->Num() > 128) return nullptr;
    auto inner = static_cast<FObjectProperty*>(array_property->GetInner());
    auto value = ObjectArrayElement(storage, storage->Num() - 1,
        array_property->GetInner()->GetElementSize());
    return value ? inner->GetObjectPropertyValue(value) : nullptr;
}

void SetText(UObject* widget, const std::string& value)
{
    if (!Valid(widget)) return;
    auto function = widget->GetFunctionByNameInChain(STR("SetText"));
    if (!function) return;
    if (value.empty()) {
        struct { FText InText; } params{FText(STR(""))};
        widget->ProcessEvent(function, &params);
        return;
    }
    const auto count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(),
        static_cast<int>(value.size()), nullptr, 0);
    if (count <= 0) return;
    RC::StringType text(static_cast<size_t>(count), L'\0');
    MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(),
        static_cast<int>(value.size()), text.data(), count);
    struct { FText InText; } params{FText(text.c_str())};
    widget->ProcessEvent(function, &params);
}

void SetEnabled(UObject* widget, bool enabled)
{
    if (!Valid(widget)) return;
    if (auto function = widget->GetFunctionByNameInChain(STR("SetIsEnabled"))) {
        struct { bool bInIsEnabled; } params{enabled};
        widget->ProcessEvent(function, &params);
    }
}

void UseChildFocus(UObject* widget)
{
    if (!Valid(widget)) return;
    auto property = widget->GetPropertyByNameInChain(STR("bIsFocusable"));
    if (!property || !property->IsA<FBoolProperty>()) return;
    auto storage = property->ContainerPtrToValuePtr<void>(widget);
    if (storage) static_cast<FBoolProperty*>(property)->SetPropertyValue(storage, false);
}

void Focus(UObject* widget)
{
    if (Valid(widget)) {
        if (auto function = widget->GetFunctionByNameInChain(STR("SetKeyboardFocus")))
            widget->ProcessEvent(function, nullptr);
    }
}

void AddToViewport(UObject* widget, int32_t z_order)
{
    if (!Valid(widget)) return;
    if (auto function = widget->GetFunctionByNameInChain(STR("AddToViewport"))) {
        struct { int32_t ZOrder{}; } params{z_order};
        widget->ProcessEvent(function, &params);
    }
}

void SetPanelViewport(UObject* widget, bool compact)
{
    if (!Valid(widget)) return;
    // A viewport UUserWidget otherwise fills the entire screen. Render scale
    // and translation do not constrain its layout or its input rectangle.
    struct Vector2 { float X{}, Y{}; };
    Vector2 available{1000.0f, compact ? 112.0f : 820.0f};
    auto library = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.Default__WidgetLayoutLibrary"));
    if (Valid(library)) {
        struct { UObject* WorldContextObject{}; Vector2 ReturnValue{}; } size{widget};
        struct { UObject* WorldContextObject{}; float ReturnValue{1.0f}; } scale{widget};
        auto get_size = library->GetFunctionByNameInChain(STR("GetViewportSize"));
        auto get_scale = library->GetFunctionByNameInChain(STR("GetViewportScale"));
        if (get_size && get_scale && get_size->GetParmsSize() == sizeof(size)) {
            library->ProcessEvent(get_size, &size);
            library->ProcessEvent(get_scale, &scale);
            if (scale.ReturnValue > 0 && size.ReturnValue.X > 0 && size.ReturnValue.Y > 0) {
                available.X = (std::min)(available.X, (std::max)(1.0f, size.ReturnValue.X / scale.ReturnValue - 96.0f));
                available.Y = (std::min)(available.Y, (std::max)(1.0f, size.ReturnValue.Y / scale.ReturnValue - 96.0f));
            }
        }
    }
    if (auto function = widget->GetFunctionByNameInChain(STR("SetDesiredSizeInViewport"))) {
        struct { Vector2 Size; } params{available};
        widget->ProcessEvent(function, &params);
    }
    if (auto function = widget->GetFunctionByNameInChain(STR("SetAlignmentInViewport"))) {
        struct { Vector2 Alignment; } params{{0.0f, 0.0f}};
        widget->ProcessEvent(function, &params);
    }
    if (auto function = widget->GetFunctionByNameInChain(STR("SetPositionInViewport"))) {
        // Positions and sizes are both logical UMG units; let the game's DPI
        // scaling handle windowed and full-screen resolutions consistently.
        struct { Vector2 Position; bool bRemoveDPIScale; } params{{48.0f, 48.0f}, false};
        widget->ProcessEvent(function, &params);
    }
}

void LinkVerticalNavigation(UObject* above, UObject* below)
{
    if (!Valid(above) || !Valid(below)) return;
    auto link = [](UObject* source, uint8_t direction, UObject* target) {
        auto function = source->GetFunctionByNameInChain(STR("SetNavigationRuleExplicit"));
        if (!function) return;
        struct { uint8_t Direction{}; UObject* InWidgetToFocus{}; } params{direction, target};
        source->ProcessEvent(function, &params);
    };
    link(above, 3, below); // UE4 EUINavigation::Down
    link(below, 2, above); // UE4 EUINavigation::Up
}

void SetCursor(UObject* owner, bool visible)
{
    if (!Valid(owner)) return;
    if (auto function = owner->GetFunctionByNameInChain(STR("showOrHideMouseCursor"));
        function && function->GetParmsSize() == 1) {
        owner->ProcessEvent(function, &visible);
    }
}

void SetGameAndUI(UObject* owner, UObject* focus)
{
    auto library = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.Default__WidgetBlueprintLibrary"));
    if (!Valid(library) || !Valid(owner) || !Valid(focus)) return;
    SetCursor(owner, true);
    if (auto function = library->GetFunctionByNameInChain(STR("SetInputMode_GameAndUI"))) {
        struct { UObject* Target{}; UObject* InWidgetToFocus{}; bool bLockMouseToViewport{}; bool bHideCursorDuringCapture{}; }
            params{owner, focus, false, false};
        library->ProcessEvent(function, &params);
    }
}

void SetGameOnly(UObject* owner)
{
    auto library = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.Default__WidgetBlueprintLibrary"));
    if (!Valid(library) || !Valid(owner)) return;
    SetCursor(owner, false);
    auto active_focus = owner->GetPropertyByNameInChain(STR("activeFocusableWidget"));
    if (active_focus && active_focus->IsA<FObjectProperty>()) {
        auto property = static_cast<FObjectProperty*>(active_focus);
        if (auto storage = property->ContainerPtrToValuePtr<void>(owner))
            property->SetObjectPropertyValue(storage, nullptr);
    }
    if (auto function = library->GetFunctionByNameInChain(STR("SetInputMode_GameOnly"))) {
        struct { UObject* PlayerController{}; } params{owner};
        library->ProcessEvent(function, &params);
    }
}

uint8_t GetVisibility(UObject* widget)
{
    if (!Valid(widget)) return 2;
    auto function = widget->GetFunctionByNameInChain(STR("GetVisibility"));
    if (!function) return 2;
    struct { uint8_t ReturnValue{}; } params{};
    widget->ProcessEvent(function, &params);
    return params.ReturnValue;
}

bool GetEnabled(UObject* widget)
{
    if (!Valid(widget)) return false;
    auto function = widget->GetFunctionByNameInChain(STR("GetIsEnabled"));
    if (!function) return true;
    struct { bool ReturnValue{}; } params{};
    widget->ProcessEvent(function, &params);
    return params.ReturnValue;
}

void SetVisibility(UObject* widget, uint8_t visibility)
{
    if (!Valid(widget)) return;
    if (auto function = widget->GetFunctionByNameInChain(STR("SetVisibility"))) {
        struct { uint8_t InVisibility{}; } params{visibility};
        widget->ProcessEvent(function, &params);
    }
}

std::string ReadText(UObject* widget)
{
    if (!Valid(widget)) return {};
    auto function = widget->GetFunctionByNameInChain(STR("GetText"));
    if (!function) return {};
    struct { FText ReturnValue; } params{};
    widget->ProcessEvent(function, &params);
    return RC::to_utf8_string(params.ReturnValue.ToString());
}

std::string Code(std::string value)
{
    std::string result;
    result.reserve(12);
    for (const unsigned char c : value) {
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
            (c >= '0' && c <= '9') || c == '-' || c == '_') result.push_back(static_cast<char>(c));
        if (result.size() == 12) break;
    }
    return result;
}

void Remove(UObject* widget)
{
    if (Valid(widget)) {
        if (auto function = widget->GetFunctionByNameInChain(STR("RemoveFromParent")))
            widget->ProcessEvent(function, nullptr);
    }
}

UObject* CreateButton(UObject* context, UClass* klass, UObject* owner)
{
    if (!Valid(context) || !klass) return nullptr;
    auto library = UObjectGlobals::FindObject(nullptr, nullptr,
        STR("/Script/UMG.Default__WidgetBlueprintLibrary"));
    if (!Valid(library)) return nullptr;
    auto create = library->GetFunctionByNameInChain(STR("Create"));
    if (!create) return nullptr;
    // TSubclassOf<UUserWidget> is a UClass pointer in this UE 4.26 ABI.
    struct {
        UObject* WorldContextObject{};
        UClass* WidgetType{};
        UObject* OwningPlayer{};
        UObject* ReturnValue{};
    } params{context, klass, owner, nullptr};
    library->ProcessEvent(create, &params);
    return Valid(params.ReturnValue) ? params.ReturnValue : nullptr;
}

UObject* AddToVerticalBox(UObject* panel, UObject* child)
{
    if (!Valid(panel) || !Valid(child)) return nullptr;
    auto function = panel->GetFunctionByNameInChain(STR("AddChildToVerticalBox"));
    if (!function) return nullptr;
    struct { UObject* Content{}; UObject* ReturnValue{}; } params{child, nullptr};
    panel->ProcessEvent(function, &params);
    return params.ReturnValue;
}

void SetSlotPadding(UObject* slot)
{
    if (!Valid(slot)) return;
    auto function = slot->GetFunctionByNameInChain(STR("SetPadding"));
    if (!function) return;
    struct { Margin InPadding; } params{Margin{0.0f, -50.0f, 0.0f, -50.0f}};
    slot->ProcessEvent(function, &params);
}

UObject* NewWidget(UObject* outer, const wchar_t* path)
{
    auto klass = UObjectGlobals::FindObject(nullptr, nullptr, path);
    return Valid(outer) && klass ? UObjectGlobals::NewObject<UObject>(outer, static_cast<UClass*>(klass)) : nullptr;
}

UObject* Attach(UObject* panel, UObject* child, const wchar_t* method = STR("SetContent"))
{
    if (!Valid(panel) || !Valid(child)) return nullptr;
    auto function = panel->GetFunctionByNameInChain(method);
    if (!function || function->GetParmsSize() != 2 * sizeof(UObject*)) return nullptr;
    struct { UObject* Content{}; UObject* ReturnValue{}; } params{child, nullptr};
    panel->ProcessEvent(function, &params);
    return params.ReturnValue;
}

template <typename T>
void SetScalar(UObject* widget, const wchar_t* method, T value)
{
    if (!Valid(widget)) return;
    if (auto function = widget->GetFunctionByNameInChain(method);
        function && function->GetParmsSize() == sizeof(T)) widget->ProcessEvent(function, &value);
}

void CopyStruct(UObject* source, const wchar_t* name, UObject* destination)
{
    if (!Valid(source) || !Valid(destination)) return;
    auto from = source->GetPropertyByNameInChain(name);
    auto to = destination->GetPropertyByNameInChain(name);
    if (!from || !to || !from->IsA<FStructProperty>() || !to->IsA<FStructProperty>() ||
        static_cast<FStructProperty*>(from)->GetStruct().Get() != static_cast<FStructProperty*>(to)->GetStruct().Get()) return;
    from->CopyCompleteValue(to->ContainerPtrToValuePtr<void>(destination), from->ContainerPtrToValuePtr<void>(source));
}

bool IsPressed(UObject* widget)
{
    if (!Valid(widget)) return false;
    auto function = widget->GetFunctionByNameInChain(STR("IsPressed"));
    if (!function || function->GetParmsSize() != sizeof(bool)) return false;
    bool pressed{};
    widget->ProcessEvent(function, &pressed);
    return pressed;
}

void ApplyStruct(UObject* widget, const wchar_t* property_name, const wchar_t* method, const wchar_t* argument)
{
    if (!Valid(widget)) return;
    auto property = widget->GetPropertyByNameInChain(property_name);
    auto function = widget->GetFunctionByNameInChain(method);
    auto parameter = function ? function->GetPropertyByNameInChain(argument) : nullptr;
    if (!property || !parameter || !property->IsA<FStructProperty>() || !parameter->IsA<FStructProperty>() ||
        !parameter->HasAnyPropertyFlags(CPF_Parm) ||
        static_cast<FStructProperty*>(property)->GetStruct().Get() != static_cast<FStructProperty*>(parameter)->GetStruct().Get()) return;
    std::vector<uint8_t> params(function->GetParmsSize());
    auto storage = parameter->ContainerPtrToValuePtr<void>(params.data());
    parameter->InitializeValue(storage);
    property->CopyCompleteValue(storage, property->ContainerPtrToValuePtr<void>(widget));
    widget->ProcessEvent(function, params.data());
    parameter->DestroyValue(storage);
}

void FontSize(UObject* text, int32_t size)
{
    auto property = Valid(text) ? text->GetPropertyByNameInChain(STR("Font")) : nullptr;
    if (!property || !property->IsA<FStructProperty>()) return;
    auto font = static_cast<FStructProperty*>(property);
    auto structure = font->GetStruct().Get();
    auto field = structure ? structure->GetPropertyByNameInChain(STR("Size")) : nullptr;
    if (field && field->IsA<FIntProperty>())
        static_cast<FIntProperty*>(field)->SetPropertyValue(
            field->ContainerPtrToValuePtr<void>(font->ContainerPtrToValuePtr<void>(text)), size);
}

UObject* Text(UObject* outer, UObject* font_source, const std::string& value, int32_t size = 24, float wrap = 0.0f)
{
    auto text = NewWidget(outer, STR("/Script/UMG.TextBlock"));
    CopyStruct(font_source, STR("Font"), text);
    CopyStruct(font_source, STR("ColorAndOpacity"), text);
    FontSize(text, size);
    ApplyStruct(text, STR("Font"), STR("SetFont"), STR("InFontInfo"));
    if (auto property = Valid(text) ? text->GetPropertyByNameInChain(STR("WrapTextAt")) : nullptr;
        property && property->IsA<FFloatProperty>())
        static_cast<FFloatProperty*>(property)->SetPropertyValue(property->ContainerPtrToValuePtr<void>(text), wrap);
    SetText(text, value);
    SetVisibility(text, 4); // text never captures input
    return text;
}

UObject* Sized(UObject* outer, UObject* child, float width, float height = 0.0f)
{
    auto box = NewWidget(outer, STR("/Script/UMG.SizeBox"));
    if (width > 0) SetScalar(box, STR("SetWidthOverride"), width);
    if (height > 0) SetScalar(box, STR("SetHeightOverride"), height);
    Attach(box, child);
    return box;
}

void Stack(UObject* panel, UObject* child, float bottom = 10.0f)
{
    auto slot = Attach(panel, child, STR("AddChildToVerticalBox"));
    SetScalar(slot, STR("SetPadding"), Margin{0, 0, 0, bottom});
    SetScalar(slot, STR("SetHorizontalAlignment"), uint8_t{0});
}

void PlainRoot(UObject* widget, UObject* content)
{
    auto root = ObjectProperty(widget, STR("RetainerBox_1"));
    struct Vector2 { float X{}, Y{}; };
    SetScalar(root, STR("SetRenderShear"), Vector2{});
    SetScalar(root, STR("SetRetainRendering"), false);
    Attach(root, content);
    UseChildFocus(widget);
}

void StyleCodeEntry(UObject* editable, UObject* label)
{
    // EditableTextBox has no reflected SetFont in this game's UE4.26 build.
    // Copy the native font/colour BEFORE Slate constructs the new input.
    if (!Valid(editable) || !Valid(label)) return;
    auto style_property = editable->GetPropertyByNameInChain(STR("WidgetStyle"));
    if (!style_property || !style_property->IsA<FStructProperty>()) return;
    auto style = static_cast<FStructProperty*>(style_property);
    auto structure = style->GetStruct().Get();
    auto storage = style->ContainerPtrToValuePtr<void>(editable);
    if (!structure || !storage) return;
    const auto copy = [label](FProperty* destination, void* container, const wchar_t* name) {
        auto source = label->GetPropertyByNameInChain(name);
        if (!source || !destination || !source->IsA<FStructProperty>() ||
            !destination->IsA<FStructProperty>()) return;
        if (static_cast<FStructProperty*>(source)->GetStruct().Get() !=
            static_cast<FStructProperty*>(destination)->GetStruct().Get()) return;
        source->CopyCompleteValue(destination->ContainerPtrToValuePtr<void>(container),
            source->ContainerPtrToValuePtr<void>(label));
    };
    copy(structure->GetPropertyByNameInChain(STR("Font")), storage, STR("Font"));
    copy(editable->GetPropertyByNameInChain(STR("Font")), editable, STR("Font"));
    copy(structure->GetPropertyByNameInChain(STR("ForegroundColor")), storage, STR("ColorAndOpacity"));
    copy(structure->GetPropertyByNameInChain(STR("ReadOnlyForegroundColor")), storage, STR("ColorAndOpacity"));
    for (const auto name : {STR("BackgroundImageNormal"), STR("BackgroundImageHovered"),
                           STR("BackgroundImageFocused"), STR("BackgroundImageReadOnly")}) {
        auto property = structure->GetPropertyByNameInChain(name);
        if (!property || !property->IsA<FStructProperty>()) continue;
        auto brush = static_cast<FStructProperty*>(property);
        auto brush_type = brush->GetStruct().Get();
        auto draw = brush_type ? brush_type->GetPropertyByNameInChain(STR("DrawAs")) : nullptr;
        if (draw && draw->IsA<FByteProperty>())
            static_cast<FByteProperty*>(draw)->SetPropertyValue(
                draw->ContainerPtrToValuePtr<void>(brush->ContainerPtrToValuePtr<void>(storage)), 0);
    }
}

std::string RulesLabel(NativeMenu::Rules rules)
{
    return rules == NativeMenu::Rules::OneLife ? "One life" : "Retry";
}

std::string ViewSignature(const NativeMenu::View& view)
{
    std::string result = std::to_string(static_cast<unsigned>(view.screen)) + "|" +
        view.error + "|" + view.name + "|" + view.lobby.id + "|" +
        view.lobby.map_id + "|" + std::to_string(view.lobby.ready) + "|" +
        std::to_string(view.lobby.can_start) + "|" + std::to_string(static_cast<unsigned>(view.lobby.rules)) +
        "|" + std::to_string(view.lobby.private_room) + std::to_string(view.lobby.editable) +
        std::to_string(view.actions_available) +
        "|" + view.party.code + "|" + std::to_string(view.party.active) + "|" +
        std::to_string(view.party.ready) + "|" + view.join_code + "|" +
        std::to_string(view.queued) + "|" + std::to_string(view.race_menu_open) + "|" +
        std::to_string(view.refresh_available) + std::to_string(view.quick_play_available) +
        std::to_string(view.create_room_available) + std::to_string(view.join_code_available) +
        std::to_string(view.party_available) + "|" + std::to_string(view.lobby.owner) + "|" +
        std::to_string(view.party.leader) + "|" + view.lobby.name + "|" +
        std::to_string(view.lobby.players) + "|" + std::to_string(view.lobby.max_players) + "|" +
        std::to_string(view.party.members) + "|" + std::to_string(view.party.max_members);
    for (size_t index = 0; index < std::min<size_t>(view.rooms.size(), 512); ++index) {
        const auto& room = view.rooms[index];
        result += "|r:" + room.id + ":" + room.name + ":" + room.map + ":" + room.mode + ":" +
            room.phase + ":" + std::to_string(room.players) + ":" + std::to_string(room.max_players) + ":" +
            std::to_string(room.ping);
    }
    for (size_t index = 0; index < std::min<size_t>(view.maps.size(), 512); ++index)
        result += "|m:" + view.maps[index].id + ":" + view.maps[index].name;
    return result;
}
} // namespace

struct NativeMenu::Button {
    FWeakObjectPtr widget;
    FWeakObjectPtr input;
    Action action;
    bool was_pressed{};
    bool main{};
    bool overlay{};
};

struct NativeRestore {
    FWeakObjectPtr widget;
    uint8_t visibility{};
    bool enabled{};
};

struct NativeMenu::Handles {
    FWeakObjectPtr menu;
    FWeakObjectPtr vertical;
    FWeakObjectPtr template_button;
    FWeakObjectPtr template_class;
    FWeakObjectPtr owner;
    FWeakObjectPtr text_entry;
    FWeakObjectPtr status_label;
    FWeakObjectPtr error_label;
    FWeakObjectPtr panel;
    FWeakObjectPtr main_slot;
    Margin main_padding;
    std::vector<NativeRestore> native_widgets;
    bool native_hidden{};
};

// C++ mod members are constructed before Unreal addresses have been resolved.
// Hook installation belongs to update(), which runs on the initialized game thread.
NativeMenu::NativeMenu() = default;

void NativeMenu::ensure_click_hook()
{
    if (m_click_hook != Hook::ERROR_ID) return;
    Hook::FCallbackOptions options{};
    options.bReadonly = true;
    options.OwnerModName = STR("RunwayMP");
    options.HookName = STR("NativeMenuOwnedButtonClick");
    m_click_hook = Hook::RegisterProcessEventPostCallback(
        [this](auto&, UObject* context, UFunction* function, void*) {
            if (!context || !function || !is_owned_widget(context) ||
                function->GetName() != STR("BndEvt__customButton_Button_165_K2Node_ComponentBoundEvent_1_OnButtonPressedEvent__DelegateSignature")) return;
            for (auto& button : m_buttons) {
                if (button.widget.Get() == context) {
                    // Do not replace a page/focused widget between mouse-down
                    // and mouse-up. The same click could hit the rebuilt page.
                    button.was_pressed = true;
                    Focus(button.input.Get());
                    break;
                }
            }
        }, options);
    if (m_click_hook != Hook::ERROR_ID)
        RC::Output::send(STR("[RunwayMP-Menu] Button click handler ready.\n"));
}

NativeMenu::~NativeMenu()
{
    // Destruction can occur after UE has stopped its game thread.  Do not
    // dereference/remove UObjects here; explicit shutdown owns that work.
    if (m_click_hook != Hook::ERROR_ID) Hook::UnregisterCallback(m_click_hook);
    delete m_handles;
}

void NativeMenu::discover_main_menu()
{
    if (m_handles && Valid(m_handles->menu.Get()) && Valid(m_handles->vertical.Get()) &&
        Valid(m_handles->template_button.Get())) {
        // The menu widget can survive a controller/world transition.  Refresh
        // its owner through UMG instead of retaining a stale controller.
        if (auto owner_function = m_handles->menu.Get()->GetFunctionByNameInChain(STR("GetOwningPlayer"))) {
            struct { UObject* ReturnValue{}; } params{};
            m_handles->menu.Get()->ProcessEvent(owner_function, &params);
            if (Valid(params.ReturnValue)) m_handles->owner = params.ReturnValue;
        }
        return;
    }

    auto menu = UObjectGlobals::FindFirstOf(STR("mainMenuWidget_C"));
    if (!Valid(menu) || menu->HasAnyFlags(RF_ClassDefaultObject)) {
        // We never invent a cooked asset path.  Once the native menu supplied
        // the class, retain its weak class reference for an in-race overlay.
        if (!m_handles || !Valid(m_handles->template_class.Get())) return;
        if (!Valid(m_handles->owner.Get())) {
            auto owner = UObjectGlobals::FindFirstOf(STR("PC_MainMenu_C"));
            if (!Valid(owner) || owner->HasAnyFlags(RF_ClassDefaultObject))
                owner = UObjectGlobals::FindFirstOf(STR("PlayerController"));
            if (Valid(owner) && !owner->HasAnyFlags(RF_ClassDefaultObject)) m_handles->owner = owner;
        }
        if (!Valid(m_handles->owner.Get())) return;
        return;
    }
    auto vertical = ObjectProperty(menu, STR("VerticalBox_158"));
    // settings is deliberately lower-case in the cooked widget.  It is only a
    // template: the native Settings widget is never rebound or relabelled.
    auto template_button = ObjectProperty(menu, STR("settings"));
    if (!Valid(vertical) || !Valid(template_button)) return;

    if (!m_handles) m_handles = new Handles{};
    else {
        clear_screen_buttons();
        set_native_menu_hidden(false);
        restore_main_layout();
        for (const auto& button : m_buttons)
            if (button.main) UnregisterFocusable(m_handles->menu.Get(), button.widget.Get());
        m_handles->native_hidden = false;
    }
    m_handles->menu = menu;
    m_handles->vertical = vertical;
    m_handles->template_button = template_button;
    m_handles->template_class = template_button->GetClassPrivate();
    auto owner_function = menu->GetFunctionByNameInChain(STR("GetOwningPlayer"));
    if (owner_function) {
        struct { UObject* ReturnValue{}; } params{};
        menu->ProcessEvent(owner_function, &params);
        m_handles->owner = params.ReturnValue;
    }
    // A menu replacement destroyed the prior generated widgets with its tree.
    std::erase_if(m_buttons, [](const Button& button) {
        if (!button.main) return false;
        Remove(button.widget.Get());
        return true;
    });
    m_screen_dirty = true;
}

void NativeMenu::inject_main_button()
{
    if (m_click_hook == Hook::ERROR_ID || !m_handles || !m_buttons.empty()) return;
    auto menu = m_handles->menu.Get();
    auto widget = CreateButton(menu, static_cast<UClass*>(m_handles->template_class.Get()), m_handles->owner.Get());
    auto slot = AddToVerticalBox(m_handles->vertical.Get(), widget);
    if (!Valid(widget) || !Valid(slot)) {
        Remove(widget);
        return;
    }
    SetSlotPadding(slot);
    auto input = ObjectProperty(widget, STR("Button_165"));
    if (!Valid(input)) { Remove(widget); return; }
    auto main_slot = ObjectProperty(m_handles->vertical.Get(), STR("Slot"));
    auto padding = Valid(main_slot) ? main_slot->GetPropertyByNameInChain(STR("Padding")) : nullptr;
    auto set_padding = Valid(main_slot) ? main_slot->GetFunctionByNameInChain(STR("SetPadding")) : nullptr;
    if (padding && padding->IsA<FStructProperty>() && padding->GetElementSize() == sizeof(Margin) && set_padding) {
        auto value = padding->ContainerPtrToValuePtr<Margin>(main_slot);
        if (value) {
            m_handles->main_slot = main_slot;
            m_handles->main_padding = *value;
            auto adjusted = *value;
            // Make room above the existing rows for the extra native banner.
            adjusted.Top -= 180.0f;
            main_slot->ProcessEvent(set_padding, &adjusted);
        }
    }
    SetText(ObjectProperty(widget, STR("displayedText")), "MULTIPLAYER");
    auto previous = LastFocusable(menu);
    RegisterFocusable(menu, widget);
    // The array stores UWidget roots.  Bridge the native last item to this
    // root without changing the menu's default focus target; the cooked
    // customButton blueprint continues to route its focused press to Button_165.
    LinkVerticalNavigation(previous, widget);
    m_buttons.push_back({widget, input, {ActionKind::OpenMultiplayer}, false, true, false});
}

void NativeMenu::queue(ActionKind kind, std::string value, Rules rules)
{
    if (m_actions.size() >= 32) return;
    m_actions.push_back({kind, std::move(value), rules});
}

bool NativeMenu::is_owned_widget(void* object) const
{
    return std::any_of(m_buttons.begin(), m_buttons.end(), [object](const Button& button) {
        return button.widget.Get() == object;
    });
}

void NativeMenu::set_native_menu_hidden(bool hidden)
{
    if (!m_handles || !Valid(m_handles->menu.Get()) || m_handles->native_hidden == hidden) return;
    if (hidden) {
        m_handles->native_widgets.clear();
        // The logo, native navigation and injected entry share this root.
        // Hide it together so none can obscure or intercept the MP overlay.
        auto widget = m_handles->menu.Get();
        m_handles->native_widgets.push_back({widget, GetVisibility(widget), GetEnabled(widget)});
        SetEnabled(widget, false);
        SetVisibility(widget, 2); // ESlateVisibility::Hidden
    } else {
        for (const auto& saved : m_handles->native_widgets) {
            auto widget = saved.widget.Get();
            SetEnabled(widget, saved.enabled);
            SetVisibility(widget, saved.visibility);
        }
        m_handles->native_widgets.clear();
    }
    m_handles->native_hidden = hidden;
}

void NativeMenu::press(Button& button)
{
    if (!GetEnabled(button.input.Get())) return;
    if (button.main) {
        if (m_view.open) return;
        m_page = 0;
        RC::Output::send(STR("[RunwayMP-Menu] Multiplayer selected.\n"));
        queue(ActionKind::OpenMultiplayer);
        return;
    }
    if (button.action.kind == ActionKind::PreviousPage) {
        if (m_page) --m_page;
        m_screen_dirty = true;
        return;
    }
    if (button.action.kind == ActionKind::NextPage) {
        ++m_page;
        m_screen_dirty = true;
        return;
    }
    if (button.action.kind == ActionKind::JoinCode || button.action.kind == ActionKind::JoinParty)
        update_join_code();
    if ((button.action.kind == ActionKind::JoinCode || button.action.kind == ActionKind::JoinParty) &&
        m_join_code.empty()) return;
    queue(button.action.kind, button.action.value.empty() ? m_join_code : button.action.value, button.action.rules);
}

void NativeMenu::clear_screen_buttons()
{
    if (m_handles && Valid(m_handles->text_entry.Get())) update_join_code();
    std::erase_if(m_buttons, [](const Button& button) {
        if (!button.overlay) return false;
        Remove(button.widget.Get());
        return true;
    });
    if (m_handles) {
        Remove(m_handles->panel.Get());
        m_handles->panel.Reset();
        m_handles->text_entry.Reset();
        m_handles->status_label.Reset();
        m_handles->error_label.Reset();
    }
}

void NativeMenu::update_join_code()
{
    if (m_handles) m_join_code = Code(ReadText(m_handles->text_entry.Get()));
}

void NativeMenu::update_dynamic_text()
{
    if (!m_handles) return;
    SetText(m_handles->status_label.Get(), NativeMenuText::BannerLabel(m_view.status, 240));
    SetText(m_handles->error_label.Get(), m_view.error.empty() ? std::string{} :
        NativeMenuText::BannerLabel("Error: " + m_view.error, 240));
}

void NativeMenu::render_view()
{
    if (!m_handles || !Valid(m_handles->template_class.Get()) || !m_screen_dirty) return;
    if (std::any_of(m_buttons.begin(), m_buttons.end(), [](const Button& button) {
        return button.overlay && IsPressed(button.input.Get());
    })) return;
    clear_screen_buttons();
    auto context = Valid(m_handles->menu.Get()) ? m_handles->menu.Get() : m_handles->owner.Get();
    auto klass = static_cast<UClass*>(m_handles->template_class.Get());
    // The cooked UserWidget supplies a safe viewport host. Its banner subtree
    // is replaced by a real panel; headings, details and status are TextBlocks.
    auto host = CreateButton(context, klass, m_handles->owner.Get());
    if (!Valid(host)) return;
    auto font = ObjectProperty(m_handles->template_button.Get(), STR("displayedText"));
    auto outer = ObjectProperty(host, STR("WidgetTree"));
    if (!Valid(outer)) { Remove(host); return; }
    auto background = NewWidget(outer, STR("/Script/UMG.Border"));
    auto layout = NewWidget(outer, STR("/Script/UMG.VerticalBox"));
    struct Color { float R{}, G{}, B{}, A{1.0f}; };
    SetScalar(background, STR("SetBrushColor"), Color{0.012f, 0.035f, 0.070f, 0.97f});
    SetScalar(background, STR("SetPadding"), Margin{28, 24, 28, 24});
    Attach(background, layout);
    // Scale one shared layout to the available viewport. The same transform
    // applies to input and visuals, including short windowed resolutions.
    auto scale = NewWidget(outer, STR("/Script/UMG.ScaleBox"));
    SetScalar(scale, STR("SetStretch"), uint8_t{2}); // ScaleToFit (UE4 EStretch)
    SetScalar(scale, STR("SetStretchDirection"), uint8_t{1}); // DownOnly
    const bool hud = m_view.screen == Screen::Racing && !m_view.race_menu_open;
    Attach(scale, Sized(outer, background, 1000, hud ? 112.0f : 820.0f));
    PlainRoot(host, scale);
    m_handles->panel = host;

    if (hud) {
        m_handles->status_label = Text(outer, font, m_view.status, 24, 920);
        Stack(layout, m_handles->status_label.Get(), 0);
        SetVisibility(host, 4);
        AddToViewport(host, 9000);
        SetPanelViewport(host, true);
        m_screen_dirty = false;
        SetGameOnly(m_handles->owner.Get());
        return;
    }

    const auto title = m_view.screen == Screen::Browser ? "MULTIPLAYER" :
        m_view.screen == Screen::Lobby ? "CUSTOM LOBBY" :
        m_view.screen == Screen::Results ? "RACE RESULTS" : "RACE MENU";
    Stack(layout, Text(outer, font, title, 40), 4);
    Stack(layout, Text(outer, font, "Runway MP" + (m_view.name.empty() ? std::string{} :
        "  /  " + NativeMenuText::BannerLabel(m_view.name, 40)), 20), 20);

    auto columns = NewWidget(outer, STR("/Script/UMG.HorizontalBox"));
    auto actions = NewWidget(outer, STR("/Script/UMG.VerticalBox"));
    auto details = NewWidget(outer, STR("/Script/UMG.VerticalBox"));
    auto action_scroll = NewWidget(outer, STR("/Script/UMG.ScrollBox"));
    auto detail_scroll = NewWidget(outer, STR("/Script/UMG.ScrollBox"));
    Attach(action_scroll, actions, STR("AddChild"));
    Attach(detail_scroll, details, STR("AddChild"));
    auto left_slot = Attach(columns, Sized(outer, action_scroll, 280), STR("AddChildToHorizontalBox"));
    SetScalar(left_slot, STR("SetPadding"), Margin{0, 0, 28, 0});
    Attach(columns, Sized(outer, detail_scroll, 630), STR("AddChildToHorizontalBox"));
    Stack(layout, Sized(outer, columns, 0, 490), 16);

    UObject* first_focus{};
    UObject* previous_focus{};
    const auto navigation = [&](UObject* input, bool enabled) {
        if (!enabled || !Valid(input)) return;
        if (!first_focus) first_focus = input;
        if (previous_focus) LinkVerticalNavigation(previous_focus, input);
        previous_focus = input;
    };
    const auto button = [&](UObject* parent, const std::string& label, Action action,
                            bool enabled = true, float width = 0.0f) {
        auto widget = CreateButton(context, klass, m_handles->owner.Get());
        auto input = ObjectProperty(widget, STR("Button_165"));
        if (!Valid(input)) { Remove(widget); return; }
        // Preserve native press delegates but use the full rectangular UButton
        // as the layout root: no nested label ScaleBox or overlapping viewport.
        auto defaults = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.Default__Button"));
        CopyStruct(defaults, STR("WidgetStyle"), input);
        ApplyStruct(input, STR("WidgetStyle"), STR("SetStyle"), STR("InStyle"));
        SetScalar(input, STR("SetBackgroundColor"), Color{0.10f, 0.33f, 0.47f, 1.0f});
        Attach(input, Text(outer, font, label, 24));
        PlainRoot(widget, input);
        auto slot = Attach(parent, Sized(outer, widget, width, 46), STR("AddChildToVerticalBox"));
        SetScalar(slot, STR("SetPadding"), Margin{0, 0, 0, 8});
        SetScalar(slot, STR("SetHorizontalAlignment"), uint8_t{width > 0 ? 1u : 0u});
        SetEnabled(input, enabled);
        SetEnabled(widget, enabled);
        navigation(input, enabled);
        m_buttons.push_back({widget, input, std::move(action), false, false, true});
    };
    const auto info = [&](UObject* parent, const std::string& value, int32_t size = 24, float bottom = 12) {
        Stack(parent, Text(outer, font, NativeMenuText::BannerLabel(value, 180), size,
            parent == actions ? 260.0f : 600.0f), bottom);
    };
    const auto page = [&](size_t count) {
        constexpr size_t page_size = 3;
        const auto pages = (std::max)(size_t{1}, (count + page_size - 1) / page_size);
        if (m_page >= pages) m_page = static_cast<uint32_t>(pages - 1);
        return std::pair{static_cast<size_t>(m_page) * page_size, pages};
    };
    const auto paging = [&](size_t pages) {
        if (pages <= 1) return;
        info(details, "Page " + std::to_string(m_page + 1) + " of " + std::to_string(pages), 18, 4);
        if (m_page) button(actions, "Previous page", {ActionKind::PreviousPage});
        if (m_page + 1 < pages) button(actions, "Next page", {ActionKind::NextPage});
    };

    if (m_view.screen == Screen::Browser) {
        info(actions, "PLAY", 22);
        button(actions, m_view.queued ? "Cancel quick play" : "Quick play",
            {m_view.queued ? ActionKind::CancelQueue : ActionKind::QuickPlay}, m_view.queued || m_view.quick_play_available);
        button(actions, "Create lobby", {ActionKind::CreateRoom}, m_view.create_room_available);
        button(actions, "Refresh servers", {ActionKind::Refresh}, m_view.refresh_available);
        info(actions, "PARTY", 22, 8);
        if (m_view.party.active) {
            info(actions, "Code: " + m_view.party.code + "  |  " + std::to_string(m_view.party.members) +
                "/" + std::to_string(m_view.party.max_members), 20, 8);
            button(actions, m_view.party.ready ? "Unready party" : "Ready party", {ActionKind::SetPartyReady}, m_view.party_available);
            button(actions, "Leave party", {ActionKind::LeaveParty}, m_view.party_available);
        } else button(actions, "Create party", {ActionKind::CreateParty}, m_view.party_available);

        info(details, "SERVERS", 28, 10);
        const auto count = (std::min)(m_view.rooms.size(), size_t{512});
        const auto [begin, pages] = page(count);
        if (!count) info(details, "No public lobbies found.", 22, 24);
        for (size_t index = begin; index < (std::min)(count, begin + 3); ++index) {
            const auto& room = m_view.rooms[index];
            info(details, room.name + "  |  " + std::to_string(room.players) + "/" + std::to_string(room.max_players), 24, 2);
            info(details, room.map + "  /  " + room.mode + "  /  " + room.phase, 18, 4);
            button(details, "Join lobby", {ActionKind::JoinRoom, room.id}, m_view.join_code_available &&
                !room.id.empty() && room.max_players && room.players < room.max_players);
        }
        paging(pages);
        info(details, "JOIN WITH A CODE", 22, 6);
        auto editable = NewWidget(outer, STR("/Script/UMG.EditableTextBox"));
        auto entry_font = Text(outer, font, "", 26);
        StyleCodeEntry(editable, entry_font);
        SetText(editable, m_join_code);
        if (auto hint = Valid(editable) ? editable->GetFunctionByNameInChain(STR("SetHintText")) : nullptr) {
            struct { FText InText; } params{FText(STR("Room or party code"))};
            editable->ProcessEvent(hint, &params);
        }
        auto field = NewWidget(outer, STR("/Script/UMG.Border"));
        SetScalar(field, STR("SetBrushColor"), Color{0.025f, 0.10f, 0.16f, 1});
        SetScalar(field, STR("SetPadding"), Margin{12, 4, 12, 4});
        Attach(field, editable);
        Stack(details, Sized(outer, field, 0, 46), 8);
        m_handles->text_entry = editable;
        SetEnabled(editable, m_view.join_code_available);
        navigation(editable, m_view.join_code_available);
        button(details, "Join room", {ActionKind::JoinCode}, m_view.join_code_available);
        button(details, "Join party", {ActionKind::JoinParty}, m_view.join_code_available);
    } else if (m_view.screen == Screen::Lobby) {
        const auto& lobby = m_view.lobby;
        info(actions, "RACE CONTROLS", 22);
        button(actions, lobby.ready ? "Unready" : "Ready", {ActionKind::SetReady}, m_view.actions_available && lobby.editable);
        button(actions, "Start match", {ActionKind::StartMatch}, m_view.actions_available && lobby.owner && lobby.can_start);
        if (lobby.owner) {
            button(actions, "Mode: " + RulesLabel(lobby.rules), {ActionKind::SetMode, {},
                lobby.rules == Rules::Retry ? Rules::OneLife : Rules::Retry}, m_view.actions_available && lobby.editable);
            button(actions, lobby.private_room ? "Make public" : "Make private",
                {ActionKind::TogglePrivacy}, m_view.actions_available && lobby.editable);
        }
        if (!m_view.error.empty()) button(actions, "Retry connection / content", {ActionKind::Refresh}, m_view.refresh_available);
        info(details, lobby.name, 28, 6);
        info(details, std::to_string(lobby.players) + "/" + std::to_string(lobby.max_players) + " players  |  " +
            (lobby.private_room ? "Private" : "Public") + "  |  " + RulesLabel(lobby.rules), 22, 8);
        if (!m_view.join_code.empty()) info(details, "Join code: " + m_view.join_code, 26, 12);
        info(details, "MAP PICKER", 26, 8);
        const auto count = (std::min)(m_view.maps.size(), size_t{512});
        const auto [begin, pages] = page(count);
        const bool alternative = std::any_of(m_view.maps.begin(), m_view.maps.end(), [&](const Map& map) {
            return !map.id.empty() && map.id != lobby.map_id;
        });
        if (lobby.owner) button(details, "Random map", {ActionKind::RandomMap},
            m_view.actions_available && lobby.editable && alternative);
        if (!count) info(details, "No maps are configured on this server.", 20, 10);
        else if (!alternative) info(details, "Only one map is configured on this server.", 20, 10);
        else info(details, std::to_string(count) + " maps available. Pick one below or choose Random map.", 20, 10);
        for (size_t index = begin; index < (std::min)(count, begin + 3); ++index) {
            const auto& map = m_view.maps[index];
            const bool selected = map.id == lobby.map_id;
            info(details, map.name + (selected ? "  (selected)" : ""), 24, 4);
            if (!selected && lobby.owner) button(details, "Select map", {ActionKind::SelectMap, map.id},
                m_view.actions_available && lobby.editable && !map.id.empty());
        }
        paging(pages);
    } else if (m_view.screen == Screen::Results) {
        info(details, "Vote for the next map", 28);
        const auto count = (std::min)(m_view.maps.size(), size_t{512});
        const auto [begin, pages] = page(count);
        for (size_t index = begin; index < (std::min)(count, begin + 3); ++index) {
            const auto& map = m_view.maps[index];
            info(details, map.name, 24, 4);
            button(details, "Vote for map", {ActionKind::VoteMap, map.id}, !map.id.empty());
        }
        paging(pages);
    } else {
        info(details, "Race in progress", 28);
        button(actions, "Resume race", {ActionKind::ToggleRaceMenu});
    }

    auto status = Text(outer, font, m_view.error.empty() ? m_view.status : "Error: " + m_view.error, 22, 925);
    Stack(layout, Sized(outer, status, 0, 58), 8);
    if (m_view.error.empty()) m_handles->status_label = status;
    else m_handles->error_label = status;
    if (m_view.screen == Screen::Browser) button(layout, "Back to Neodash", {ActionKind::CloseMultiplayer}, true, 280);
    else if (m_view.screen == Screen::Racing) button(layout, "Leave multiplayer", {ActionKind::LeaveMatch}, true, 280);
    else button(layout, "Leave lobby", {ActionKind::LeaveRoom}, m_view.actions_available, 280);
    AddToViewport(host, 9000);
    SetPanelViewport(host, false);
    m_screen_dirty = false;
    if (Valid(first_focus)) { Focus(first_focus); SetGameAndUI(m_handles->owner.Get(), first_focus); }
}


void NativeMenu::update(const View& view)
{
    ++m_tick;
    if (m_tick == 1 || m_tick % DiscoveryPeriod == 0) ensure_click_hook();
    if (!m_handles || m_tick % DiscoveryPeriod == 0) discover_main_menu();
    inject_main_button();
    for (auto& button : m_buttons) {
        if (button.was_pressed && !IsPressed(button.input.Get())) {
            button.was_pressed = false;
            press(button);
        }
    }

    const bool closing_race_menu = m_view.race_menu_open && !view.race_menu_open;
    if (m_view.screen != view.screen) m_page = 0;
    const auto signature = ViewSignature(view);
    if (m_view.open != view.open || signature != m_last_status) m_screen_dirty = true;
    m_last_status = signature;
    m_view = view;
    if (!view.join_code.empty()) m_join_code = Code(view.join_code);
    update_dynamic_text();

    if (!view.open) {
        if (m_was_open) {
            clear_screen_buttons();
            set_native_menu_hidden(false);
            restore_input();
        }
        m_was_open = false;
    } else {
        m_was_open = true;
        set_native_menu_hidden(true);
        if (closing_race_menu) SetGameOnly(m_handles ? m_handles->owner.Get() : nullptr);
        render_view();
        if (m_tick % DiscoveryPeriod == 0 && m_handles && Valid(m_handles->panel.Get()))
            SetPanelViewport(m_handles->panel.Get(), view.screen == Screen::Racing && !view.race_menu_open);
    }

}

std::vector<NativeMenu::Action> NativeMenu::take_actions()
{
    return std::exchange(m_actions, {});
}

void NativeMenu::request_toggle_race_menu()
{
    if (m_view.open && m_view.screen == Screen::Racing) queue(ActionKind::ToggleRaceMenu);
}

void NativeMenu::close()
{
    if (m_was_open) queue(ActionKind::CloseMultiplayer);
    clear_screen_buttons();
    set_native_menu_hidden(false);
    restore_input();
    m_was_open = false;
    m_screen_dirty = true;
}

void NativeMenu::restore_input()
{
    auto owner = m_handles ? m_handles->owner.Get() : nullptr;
    for (const auto& button : m_buttons) {
        if (button.main && Valid(button.input.Get()) && m_handles && Valid(m_handles->menu.Get())) {
            Focus(button.input.Get());
            SetGameAndUI(owner, button.input.Get());
            return;
        }
    }
    SetGameOnly(owner);
}

void NativeMenu::restore_main_layout()
{
    if (!m_handles) return;
    auto slot = m_handles->main_slot.Get();
    if (Valid(slot)) {
        if (auto function = slot->GetFunctionByNameInChain(STR("SetPadding")))
            slot->ProcessEvent(function, &m_handles->main_padding);
    }
    m_handles->main_slot.Reset();
}

void NativeMenu::shutdown()
{
    clear_screen_buttons();
    set_native_menu_hidden(false);
    restore_main_layout();
    SetGameOnly(m_handles ? m_handles->owner.Get() : nullptr);
    for (const auto& button : m_buttons) {
        if (!button.main) continue;
        if (m_handles) UnregisterFocusable(m_handles->menu.Get(), button.widget.Get());
        Remove(button.widget.Get());
    }
    m_buttons.clear();
    if (m_click_hook != Hook::ERROR_ID) {
        Hook::UnregisterCallback(m_click_hook);
        m_click_hook = Hook::ERROR_ID;
    }
    delete m_handles;
    m_handles = nullptr;
}
