#include "NativeMenu.hpp"

#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/FText.hpp>
#include <Unreal/Hooks/Hooks.hpp>
#include <Unreal/UObjectGlobals.hpp>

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

void SetTranslation(UObject* widget, float x, float y)
{
    if (!Valid(widget)) return;
    if (auto function = widget->GetFunctionByNameInChain(STR("SetRenderTranslation"))) {
        struct Vector2 { float X{}, Y{}; } params{x, y};
        widget->ProcessEvent(function, &params);
    }
}

void SetScale(UObject* widget, float x, float y)
{
    if (!Valid(widget)) return;
    if (auto function = widget->GetFunctionByNameInChain(STR("SetRenderScale"))) {
        struct Vector2 { float X{}, Y{}; } params{x, y};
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

void SetGameAndUI(UObject* owner, UObject* focus)
{
    auto library = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.Default__WidgetBlueprintLibrary"));
    if (!Valid(library) || !Valid(owner) || !Valid(focus)) return;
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

std::string Truncate(std::string text, size_t maximum = 72)
{
    if (text.size() <= maximum) return text;
    text.resize(maximum - 3);
    return text + "...";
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
        "|" + std::to_string(view.lobby.private_room) +
        "|" + view.party.code + "|" + std::to_string(view.party.active) + "|" +
        std::to_string(view.party.ready) + "|" + view.join_code + "|" +
        std::to_string(view.queued) + "|" + std::to_string(view.race_menu_open);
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
    std::vector<NativeRestore> native_widgets;
    bool native_hidden{};
};

NativeMenu::NativeMenu()
{
    Hook::FCallbackOptions options{};
    options.OwnerModName = STR("RunwayMP");
    options.HookName = STR("NativeMenuOwnedButtonClick");
    m_click_hook = Hook::RegisterProcessEventPostCallback(
        [this](auto&, UObject* context, UFunction* function, void*) {
            if (!context || !function || !is_owned_widget(context) ||
                function->GetName() != STR("BndEvt__customButton_Button_165_K2Node_ComponentBoundEvent_1_OnButtonPressedEvent__DelegateSignature")) return;
            for (auto& button : m_buttons) {
                if (button.widget.Get() == context) { press(button); break; }
            }
        }, options);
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
    if (!m_handles || !m_buttons.empty()) return;
    auto menu = m_handles->menu.Get();
    auto widget = CreateButton(menu, static_cast<UClass*>(m_handles->template_class.Get()), m_handles->owner.Get());
    auto slot = AddToVerticalBox(m_handles->vertical.Get(), widget);
    if (!Valid(widget) || !Valid(slot)) {
        Remove(widget);
        return;
    }
    SetSlotPadding(slot);
    SetText(ObjectProperty(widget, STR("displayedText")), "MULTIPLAYER");
    auto input = ObjectProperty(widget, STR("Button_165"));
    if (!Valid(input)) { Remove(widget); return; }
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
    static constexpr const wchar_t* names[]{STR("newCampaignButton"), STR("onlineLevels"),
        STR("levelEditor"), STR("shop"), STR("credits"), STR("settings"), STR("exitGame")};
    if (hidden) {
        m_handles->native_widgets.clear();
        for (const auto* name : names) {
            auto widget = ObjectProperty(m_handles->menu.Get(), name);
            if (!Valid(widget)) continue;
            m_handles->native_widgets.push_back({widget, GetVisibility(widget), GetEnabled(widget)});
            SetEnabled(widget, false);
            SetVisibility(widget, 2); // ESlateVisibility::Hidden
        }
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
    if (button.main) {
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
    std::erase_if(m_buttons, [](const Button& button) {
        if (!button.overlay) return false;
        Remove(button.widget.Get());
        return true;
    });
    if (m_handles) {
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
    SetText(m_handles->status_label.Get(), Truncate(m_view.status));
    SetText(m_handles->error_label.Get(), m_view.error.empty() ? std::string{} :
        Truncate("ERROR: " + m_view.error));
}

void NativeMenu::render_view()
{
    if (!m_handles || !Valid(m_handles->template_class.Get()) || !m_screen_dirty) return;
    clear_screen_buttons();
    m_screen_dirty = false;

    enum class RowKind { Button, CodeEntry };
    struct Row {
        std::string label;
        Action action;
        bool enabled{true};
        RowKind kind{RowKind::Button};
    };
    // Keep construction separate from rendering.  A server may advertise a
    // large catalog, but only the current page ever becomes a viewport widget.
    std::vector<Row> content;
    std::vector<Row> persistent;
    const auto content_row = [&content](std::string label, Action action = {}, bool enabled = true,
                                 RowKind kind = RowKind::Button) {
        content.push_back({std::move(label), std::move(action), enabled, kind});
    };
    const auto persistent_row = [&persistent](std::string label, Action action, bool enabled = true) {
        persistent.push_back({std::move(label), std::move(action), enabled});
    };

    content_row("RUNWAY MP  " + (m_view.name.empty() ? std::string{"Multiplayer"} : m_view.name), {}, false);
    if (!m_view.error.empty()) content_row("ERROR: " + m_view.error, {}, false);
    if (m_view.screen == Screen::Browser) {
        persistent_row("BACK", {ActionKind::CloseMultiplayer});
        if (m_view.queued) content_row("CANCEL QUEUE", {ActionKind::CancelQueue});
        else content_row("QUICK PLAY", {ActionKind::QuickPlay}, m_view.quick_play_available);
        content_row("REFRESH SERVERS", {ActionKind::Refresh}, m_view.refresh_available);
        content_row("CREATE CUSTOM MATCH", {ActionKind::CreateRoom}, m_view.create_room_available);
        if (m_view.party.active) {
            content_row("PARTY " + m_view.party.code + "  " + std::to_string(m_view.party.members) + "/" +
                std::to_string(m_view.party.max_members) + (m_view.party.ready ? " READY" : " NOT READY"), {}, false);
            content_row(m_view.party.ready ? "UNREADY PARTY" : "READY PARTY", {ActionKind::SetPartyReady},
                m_view.party_available);
            content_row("LEAVE PARTY", {ActionKind::LeaveParty}, m_view.party_available);
        } else {
            content_row("CREATE PARTY", {ActionKind::CreateParty}, m_view.party_available);
        }
        content_row("ROOM OR PARTY CODE", {}, m_view.join_code_available, RowKind::CodeEntry);
        content_row("JOIN ROOM CODE", {ActionKind::JoinCode}, m_view.join_code_available);
        content_row("JOIN PARTY CODE", {ActionKind::JoinParty}, m_view.join_code_available);
        for (size_t index = 0; index < std::min<size_t>(m_view.rooms.size(), 512); ++index) {
            const auto& room = m_view.rooms[index];
            const bool joinable = !room.id.empty() && room.max_players != 0 && room.players < room.max_players;
            const auto latency = room.ping ? std::to_string(room.ping) + "ms" : std::string{"ping ?"};
            content_row("JOIN " + room.name + "  " + room.map + "  " + std::to_string(room.players) + "/" +
                std::to_string(room.max_players) + "  " + latency + "  " + room.phase,
                {ActionKind::JoinRoom, room.id}, joinable);
        }
        for (size_t index = 0; index < std::min<size_t>(m_view.maps.size(), 512); ++index) {
            const auto& map = m_view.maps[index];
            content_row("SUGGEST " + map.name, {ActionKind::SuggestMap, map.id}, !map.id.empty());
        }
    } else if (m_view.screen == Screen::Lobby) {
        const auto& lobby = m_view.lobby;
        persistent_row("LEAVE ROOM", {ActionKind::LeaveRoom});
        content_row("ROOM " + lobby.name + "  " + std::to_string(lobby.players) + "/" +
            std::to_string(lobby.max_players), {}, false);
        content_row(lobby.ready ? "UNREADY" : "READY", {ActionKind::SetReady});
        content_row("MODE: " + RulesLabel(lobby.rules),
            {ActionKind::SetMode, {}, lobby.rules == Rules::Retry ? Rules::OneLife : Rules::Retry}, lobby.owner);
        content_row(lobby.private_room ? "PRIVATE ROOM" : "PUBLIC ROOM", {ActionKind::TogglePrivacy}, lobby.owner);
        content_row("START MATCH", {ActionKind::StartMatch}, lobby.owner && lobby.can_start);
        for (size_t index = 0; index < std::min<size_t>(m_view.maps.size(), 512); ++index) {
            const auto& map = m_view.maps[index];
            const bool selected = map.id == lobby.map_id;
            content_row((selected ? "MAP: " : "SELECT MAP: ") + map.name,
                {ActionKind::SelectMap, map.id}, lobby.owner && !map.id.empty() && !selected);
        }
    } else if (m_view.screen == Screen::Racing) {
        persistent_row("CLOSE MENU", {ActionKind::ToggleRaceMenu});
        persistent_row("LEAVE MULTIPLAYER", {ActionKind::LeaveMatch});
        content_row("RACE IN PROGRESS", {}, false);
    } else {
        persistent_row("LEAVE ROOM", {ActionKind::LeaveRoom});
        content_row("RESULTS", {}, false);
        for (size_t index = 0; index < std::min<size_t>(m_view.maps.size(), 512); ++index) {
            const auto& map = m_view.maps[index];
            content_row("VOTE " + map.name, {ActionKind::VoteMap, map.id}, !map.id.empty());
        }
    }

    // One slot is reserved for the changing status/error footer.  It keeps
    // queue and round state visible without rebuilding the page every tick.
    constexpr size_t PageRows = 5;
    const size_t page_count = std::max<size_t>(1, (content.size() + PageRows - 1) / PageRows);
    if (m_page >= page_count) m_page = static_cast<uint32_t>(page_count - 1);
    const size_t begin = static_cast<size_t>(m_page) * PageRows;
    const size_t end = (std::min)(content.size(), begin + PageRows);

    size_t rows{};
    UObject* first_focus{};
    auto add = [this, &rows, &first_focus](std::string label, Action action, bool enabled = true) -> UObject* {
        if (rows >= 9) return nullptr;
        auto context = Valid(m_handles->menu.Get()) ? m_handles->menu.Get() : m_handles->owner.Get();
        auto widget = CreateButton(context, static_cast<UClass*>(m_handles->template_class.Get()), m_handles->owner.Get());
        if (!Valid(widget)) return nullptr;
        AddToViewport(widget, 9000);
        // 8 rows at this scale fit a 720p viewport, and remain compact at
        // 1080p.  Every generated root has a distinct hit rectangle.
        const float y = 48.0f + static_cast<float>(rows++) * 80.0f;
        SetTranslation(widget, 48.0f, y);
        SetScale(widget, 0.62f, 0.62f);
        SetText(ObjectProperty(widget, STR("displayedText")), Truncate(std::move(label)));
        auto input = ObjectProperty(widget, STR("Button_165"));
        if (!Valid(input)) { Remove(widget); return nullptr; }
        SetEnabled(input, enabled);
        if (enabled && !first_focus) first_focus = input;
        for (auto it = m_buttons.rbegin(); enabled && it != m_buttons.rend(); ++it) {
            if (it->overlay && Valid(it->input.Get()) && GetEnabled(it->input.Get())) { LinkVerticalNavigation(it->input.Get(), input); break; }
        }
        m_buttons.push_back({widget, input, std::move(action), false, false, true});
        return ObjectProperty(widget, STR("displayedText"));
    };
    auto add_code_entry = [this, &rows, &first_focus]() {
        if (rows >= 9) return;
        auto outer = CreateButton(Valid(m_handles->menu.Get()) ? m_handles->menu.Get() : m_handles->owner.Get(),
            static_cast<UClass*>(m_handles->template_class.Get()), m_handles->owner.Get());
        auto editable_class = UObjectGlobals::FindObject(nullptr, nullptr, STR("/Script/UMG.EditableTextBox"));
        auto editable = editable_class ? UObjectGlobals::NewObject<UObject>(outer, static_cast<UClass*>(editable_class)) : nullptr;
        auto host = ObjectProperty(outer, STR("hitBox"));
        if (!Valid(outer) || !Valid(editable) || !Valid(host)) { Remove(outer); return; }
        auto set_content = host->GetFunctionByNameInChain(STR("SetContent"));
        if (!set_content) { Remove(outer); return; }
        struct { UObject* Content{}; } params{editable};
        host->ProcessEvent(set_content, &params);
        AddToViewport(outer, 9000);
        SetTranslation(outer, 48.0f, 48.0f + static_cast<float>(rows++) * 80.0f);
        SetScale(outer, 0.62f, 0.62f);
        SetText(editable, m_join_code);
        if (auto hint = editable->GetFunctionByNameInChain(STR("SetHintText"))) {
            struct { FText InText; } hint_params{FText(STR("Room or party code"))};
            editable->ProcessEvent(hint, &hint_params);
        }
        m_handles->text_entry = editable;
        if (!first_focus) first_focus = editable;
        for (auto it = m_buttons.rbegin(); it != m_buttons.rend(); ++it) {
            if (it->overlay && Valid(it->input.Get()) && GetEnabled(it->input.Get())) {
                LinkVerticalNavigation(it->input.Get(), editable);
                break;
            }
        }
        m_buttons.push_back({outer, editable, {}, false, false, true});
    };

    // Racing HUD has no input capture or pause behavior.  It intentionally
    // renders only when the explicit in-race menu is open.
    if (m_view.screen == Screen::Racing && !m_view.race_menu_open) {
        m_handles->status_label = add(m_view.status.empty() ? "RUNWAY MP RACE" : m_view.status, {}, false);
        return;
    }
    for (size_t index = begin; index < end; ++index) {
        const auto& row = content[index];
        if (row.kind == RowKind::CodeEntry) add_code_entry();
        else {
            auto label = add(row.label, row.action, row.enabled);
            if (row.label.rfind("ERROR: ", 0) == 0) m_handles->error_label = label;
        }
    }
    if (m_page) add("PREVIOUS PAGE", {ActionKind::PreviousPage});
    if (static_cast<size_t>(m_page + 1) < page_count) add("NEXT PAGE", {ActionKind::NextPage});
    for (const auto& row : persistent) add(row.label, row.action, row.enabled);
    if (!m_view.error.empty()) m_handles->error_label = add("ERROR: " + m_view.error, {}, false);
    else m_handles->status_label = add(m_view.status.empty() ? "RUNWAY MP" : m_view.status, {}, false);
    if (Valid(first_focus)) { Focus(first_focus); SetGameAndUI(m_handles->owner.Get(), first_focus); }
}

void NativeMenu::update(const View& view)
{
    ++m_tick;
    if (!m_handles || m_tick % DiscoveryPeriod == 0) discover_main_menu();
    inject_main_button();

    const bool closing_race_menu = m_view.race_menu_open && !view.race_menu_open;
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
            SetGameOnly(m_handles ? m_handles->owner.Get() : nullptr);
            if (!m_buttons.empty()) Focus(m_buttons.front().input.Get());
        }
        m_was_open = false;
    } else {
        m_was_open = true;
        set_native_menu_hidden(true);
        if (closing_race_menu) SetGameOnly(m_handles ? m_handles->owner.Get() : nullptr);
        render_view();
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
    SetGameOnly(m_handles ? m_handles->owner.Get() : nullptr);
    m_was_open = false;
    m_screen_dirty = true;
    if (!m_buttons.empty()) Focus(m_buttons.front().input.Get());
}

void NativeMenu::shutdown()
{
    clear_screen_buttons();
    set_native_menu_hidden(false);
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
