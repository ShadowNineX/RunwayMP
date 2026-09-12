#include "EntityManager.hpp"
#include "VehicleVisuals.hpp"
#include "LevelStateSync.hpp"

#include <DynamicOutput/DynamicOutput.hpp>
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/CoreUObject/UObject/FStrProperty.hpp>
#include <Unreal/FText.hpp>
#include <Unreal/FSoftObjectPath.hpp>
#include <Unreal/GameplayStatics.hpp>
#include <Unreal/Hooks/Hooks.hpp>
#include <Unreal/World.hpp>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstring>
#include <exception>
#include <limits>
#include <utility>
#include <vector>

namespace
{
using Clock = std::chrono::steady_clock;
constexpr auto SendInterval = std::chrono::milliseconds(33);
constexpr auto DiscoveryInterval = std::chrono::milliseconds(500);
constexpr auto RemoteStateTimeout = std::chrono::milliseconds(2500);
double MotionTime(Clock::time_point time)
{
    return std::chrono::duration<double>(time.time_since_epoch()).count();
}

struct WorldOrigin
{
    int32_t X{0};
    int32_t Y{0};
    int32_t Z{0};
};

// Neodash is UE 4.26, where FVector2D is two floats.  Do not use UE4SS's
// version-generic FVector2D as a ProcessEvent parameter: it reserves UE5
// storage and would shift the return value in these UMG calls.
struct UMGVector2D
{
    float X{};
    float Y{};
};

struct UMGAnchors
{
    UMGVector2D Minimum{};
    UMGVector2D Maximum{};
};

bool IsObjectValid(RC::Unreal::UObject *obj)
{
    if (!obj)
        return false;
    constexpr auto invalid_flags = static_cast<RC::Unreal::EObjectFlags>(
        static_cast<uint32_t>(RC::Unreal::RF_BeginDestroyed) |
        static_cast<uint32_t>(RC::Unreal::RF_FinishDestroyed));
    return !obj->HasAnyFlags(invalid_flags);
}

RC::Unreal::UObject *GetObjectProperty(RC::Unreal::UObject *obj, const wchar_t *name)
{
    if (!IsObjectValid(obj))
        return nullptr;
    auto property = obj->GetPropertyByNameInChain(name);
    if (!property)
        return nullptr;
    auto object_property = static_cast<RC::Unreal::FObjectProperty *>(property);
    auto value = object_property->ContainerPtrToValuePtr<void>(obj);
    return value ? object_property->GetObjectPropertyValue(value) : nullptr;
}

bool GetFloatProperty(RC::Unreal::UObject* obj, const wchar_t* name, float& out_value)
{
    if (!IsObjectValid(obj))
        return false;
    auto property = obj->GetPropertyByNameInChain(name);
    if (!property)
        return false;
    auto float_property = static_cast<RC::Unreal::FFloatProperty*>(property);
    auto value = float_property->ContainerPtrToValuePtr<void>(obj);
    if (!value)
        return false;
    out_value = float_property->GetPropertyValue(value);
    return true;
}

bool GetBoolProperty(RC::Unreal::UObject* object, const wchar_t* name, bool& result)
{
    if (!IsObjectValid(object)) return false;
    auto property = static_cast<RC::Unreal::FBoolProperty*>(object->GetPropertyByNameInChain(name));
    if (!property) return false;
    auto value = property->ContainerPtrToValuePtr<void>(object);
    if (!value) return false;
    result = property->GetPropertyValue(value);
    return true;
}

void SetBoolProperty(RC::Unreal::UObject* object, const wchar_t* name, bool value)
{
    if (!IsObjectValid(object)) return;
    auto property = static_cast<RC::Unreal::FBoolProperty*>(object->GetPropertyByNameInChain(name));
    if (property)
        property->SetPropertyValue(property->ContainerPtrToValuePtr<void>(object), value);
}

bool SetFloatProperty(RC::Unreal::UObject* obj, const wchar_t* name, float value)
{
    if (!IsObjectValid(obj))
        return false;
    auto property = obj->GetPropertyByNameInChain(name);
    if (!property)
        return false;
    auto float_property = static_cast<RC::Unreal::FFloatProperty*>(property);
    auto property_value = float_property->ContainerPtrToValuePtr<void>(obj);
    if (!property_value)
        return false;
    float_property->SetPropertyValue(property_value, value);
    return true;
}

bool GetWidgetVisibility(RC::Unreal::UObject* widget, uint8_t& out_visibility)
{
    if (!IsObjectValid(widget))
        return false;
    auto function = widget->GetFunctionByNameInChain(STR("GetVisibility"));
    if (!function)
        return false;
    struct { uint8_t ReturnValue{}; } params{};
    widget->ProcessEvent(function, &params);
    out_visibility = params.ReturnValue;
    return true;
}

void SetWidgetVisibility(RC::Unreal::UObject* widget, uint8_t visibility)
{
    if (!IsObjectValid(widget))
        return;
    auto function = widget->GetFunctionByNameInChain(STR("SetVisibility"));
    if (!function)
        return;
    struct { uint8_t InVisibility{}; } params{visibility};
    widget->ProcessEvent(function, &params);
}

void SetStopwatchDisplay(RC::Unreal::UObject* widget, bool enabled)
{
    if (!IsObjectValid(widget))
        return;
    auto function = widget->GetFunctionByNameInChain(STR("toggleStopwatchDisplay"));
    if (!function)
        return;
    struct { bool enable{}; } params{enabled};
    widget->ProcessEvent(function, &params);
}

void SetSceneComponentVisibility(RC::Unreal::UObject* component, bool visible)
{
    if (!IsObjectValid(component))
        return;
    auto function = component->GetFunctionByNameInChain(STR("SetVisibility"));
    if (!function)
        return;
    struct
    {
        bool NewVisibility{};
        bool bPropagateToChildren{};
    } params{visible, true};
    component->ProcessEvent(function, &params);
}

RC::StringType GetCurrentLevelName(RC::Unreal::FWeakObjectPtr& game_instance)
{
    auto instance = game_instance.Get();
    if (!IsObjectValid(instance))
    {
        instance =
            RC::Unreal::UObjectGlobals::FindFirstOf(
                STR("neodashGameInstance_C"));
        game_instance = instance;
    }
    if (!IsObjectValid(instance) ||
        instance->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject))
    {
        return {};
    }

    auto level_property =
        instance->GetPropertyByNameInChain(STR("currentlLevelID"));
    if (!level_property)
        return {};
    auto struct_property =
        static_cast<RC::Unreal::FStructProperty*>(level_property);
    auto level_value =
        struct_property->ContainerPtrToValuePtr<void>(instance);
    auto level_struct = struct_property->GetStruct().Get();
    if (!level_value || !level_struct)
        return {};

    auto name_property = level_struct->GetPropertyByNameInChain(
        STR("levelName_16_56B9FAFA4240C9D92AB904AE3B064569"));
    if (!name_property)
        return {};
    auto name_value = name_property->ContainerPtrToValuePtr<void>(level_value);
    if (!name_value)
        return {};

    const auto& level_name =
        static_cast<RC::Unreal::FStrProperty*>(name_property)
            ->GetPropertyValue(name_value);
    return { *level_name, static_cast<size_t>(level_name.Len()) };
}

// Blueprint level IDs own FString and TArray storage.  The generated SDK has
// disagreed about their total size between dumps, so travel copies the live
// reflected value instead of treating FlevelID as a C++ packet.
class ReflectedParameters
{
public:
    explicit ReflectedParameters(RC::Unreal::UFunction* function) : m_function(function)
    {
        if (!function || function->GetPropertiesSize() <= 0 ||
            function->GetPropertiesSize() > 64 * 1024)
            return;
        m_data.resize(function->GetPropertiesSize());
        for (auto property : function->ForEachProperty())
            if (property->HasAnyPropertyFlags(RC::Unreal::CPF_Parm))
                property->InitializeValue_InContainer(m_data.data());
    }

    ~ReflectedParameters()
    {
        if (m_data.empty() || !m_function)
            return;
        for (auto property : m_function->ForEachProperty())
            if (property->HasAnyPropertyFlags(RC::Unreal::CPF_Parm))
                property->DestroyValue_InContainer(m_data.data());
    }

    void* data() { return m_data.empty() ? nullptr : m_data.data(); }

private:
    RC::Unreal::UFunction* m_function{};
    std::vector<uint8_t> m_data;
};

bool LevelIdMatches(RC::Unreal::FStructProperty* level_property, void* level_value,
                    const std::string& requested_id)
{
    if (!level_property || !level_value || requested_id.empty())
        return false;
    auto level_struct = level_property->GetStruct().Get();
    if (!level_struct)
        return false;
    auto name_base = level_struct->GetPropertyByNameInChain(
        STR("levelName_16_56B9FAFA4240C9D92AB904AE3B064569"));
    if (!name_base || !name_base->IsA<RC::Unreal::FStrProperty>())
        return false;
    auto name_property = static_cast<RC::Unreal::FStrProperty*>(name_base);
    auto name_value = name_property->ContainerPtrToValuePtr<void>(level_value);
    if (!name_value)
        return false;
    const auto& name = name_property->GetPropertyValue(name_value);
    return RC::to_utf8_string(std::basic_string_view<TCHAR>{
               *name, static_cast<size_t>(name.Len())}) == requested_id;
}

bool CopyApprovedLevelId(RC::Unreal::UObject* game_instance,
                         const std::string& requested_id,
                         RC::Unreal::FStructProperty* destination, void* destination_value)
{
    if (!IsObjectValid(game_instance) || !destination || !destination_value)
        return false;
    auto levels_base = game_instance->GetPropertyByNameInChain(STR("gameLevels"));
    if (!levels_base || !levels_base->IsA<RC::Unreal::FArrayProperty>())
        return false;
    auto levels_property = static_cast<RC::Unreal::FArrayProperty*>(levels_base);
    if (!levels_property->GetInner() ||
        !levels_property->GetInner()->IsA<RC::Unreal::FStructProperty>())
        return false;
    auto element_property = static_cast<RC::Unreal::FStructProperty*>(levels_property->GetInner());
    auto array_value = levels_property->ContainerPtrToValuePtr<void>(game_instance);
    if (!element_property || !array_value)
        return false;
    RC::Unreal::FScriptArrayHelper levels(levels_property, array_value);
    if (levels.Num() < 0 || levels.Num() > 1024)
        return false;
    for (int32_t index = 0; index < levels.Num(); ++index)
    {
        auto value = levels.GetRawPtr(index);
        if (element_property->GetStruct().Get() == destination->GetStruct().Get() &&
            LevelIdMatches(element_property, value, requested_id))
        {
            destination->CopyCompleteValue(destination_value, value);
            return true;
        }
    }
    return false;
}

bool PrepareNativeLevelId(RC::Unreal::UObject* instance,
                          const NetworkManager::ApprovedMapMetadata& map,
                          RC::Unreal::FStructProperty* destination, void* value)
{
    if (!destination || !value || map.native_id.empty()) return false;
    if (!map.custom_content) return CopyApprovedLevelId(instance, map.native_id, destination, value);
    // The parameter buffer already initialized this live Blueprint struct.
    // Only assign reflected fields; its FString/TArray layout is not an ABI.
    auto type = destination->GetStruct().Get();
    if (!type) return false;
    const auto set_string = [type, value](const wchar_t* field, const std::string& text) {
        auto base = type->GetPropertyByNameInChain(field);
        if (!base || !base->IsA<RC::Unreal::FStrProperty>()) return false;
        const RC::StringType wide{text.begin(), text.end()};
        static_cast<RC::Unreal::FStrProperty*>(base)->SetPropertyValue(
            base->ContainerPtrToValuePtr<void>(value), RC::Unreal::FString(wide.c_str()));
        return true;
    };
    return set_string(STR("levelName_16_56B9FAFA4240C9D92AB904AE3B064569"), map.native_id) &&
           set_string(STR("levelDisplayName_19_23FB8975430762D7D162FE813CE1F78E"), map.id);
}

RC::Unreal::UObject *GetCurrentGameMode(RC::Unreal::UObject *world)
{
    auto gameplay_statics = RC::Unreal::UObjectGlobals::FindObject(
        nullptr, nullptr, STR("/Script/Engine.Default__GameplayStatics"));
    if (!gameplay_statics)
        return nullptr;
    auto function = gameplay_statics->GetFunctionByNameInChain(STR("GetGameMode"));
    if (!function)
        return nullptr;
    struct
    {
        RC::Unreal::UObject *WorldContextObject;
        RC::Unreal::UObject *ReturnValue;
    } params{world, nullptr};
    gameplay_statics->ProcessEvent(function, &params);
    return params.ReturnValue;
}

RC::StringType ToEngineString(const std::string& value)
{
    return {value.begin(), value.end()};
}

RC::StringType Utf8ToEngineString(const std::string& value)
{
    if (value.empty())
        return {};
    const auto length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS,
                                             value.data(),
                                             static_cast<int>(value.size()),
                                             nullptr, 0);
    if (length <= 0)
        return ToEngineString(value);
    RC::StringType result(static_cast<size_t>(length), L'\0');
    MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, value.data(),
                        static_cast<int>(value.size()), result.data(), length);
    return result;
}

void RemoveWidgetFromParent(RC::Unreal::UObject* widget)
{
    if (!IsObjectValid(widget))
        return;
    auto function = widget->GetFunctionByNameInChain(STR("RemoveFromParent"));
    if (function)
        widget->ProcessEvent(function, nullptr);
}

RC::Unreal::UObject* AddChildToCanvas(RC::Unreal::UObject* canvas,
                                      RC::Unreal::UObject* child)
{
    if (!IsObjectValid(canvas) || !IsObjectValid(child))
        return nullptr;
    auto function = canvas->GetFunctionByNameInChain(STR("AddChildToCanvas"));
    if (!function)
        return nullptr;
    struct
    {
        RC::Unreal::UObject* Content{};
        RC::Unreal::UObject* ReturnValue{};
    } params{child, nullptr};
    canvas->ProcessEvent(function, &params);
    return params.ReturnValue;
}

void SetCanvasSlotPosition(RC::Unreal::UObject* slot, UMGVector2D position)
{
    if (!IsObjectValid(slot))
        return;
    auto function = slot->GetFunctionByNameInChain(STR("SetPosition"));
    if (function)
    {
        struct { UMGVector2D InPosition; } params{position};
        slot->ProcessEvent(function, &params);
    }
}

void SetCanvasSlotAlignment(RC::Unreal::UObject* slot, UMGVector2D alignment)
{
    if (!IsObjectValid(slot))
        return;
    auto function = slot->GetFunctionByNameInChain(STR("SetAlignment"));
    if (function)
    {
        struct { UMGVector2D InAlignment; } params{alignment};
        slot->ProcessEvent(function, &params);
    }
}

void SetCanvasSlotSize(RC::Unreal::UObject* slot, UMGVector2D size)
{
    if (auto function = slot->GetFunctionByNameInChain(STR("SetSize")))
        slot->ProcessEvent(function, &size);
}

void PrepareMarkerStyle(RC::Unreal::UObject* icon,
                        RC::Unreal::UObject* icon_template,
                        RC::Unreal::UObject* name)
{
    // Copy only the brush: copying the whole template also copies its native
    // panel Slot and Blueprint bindings.
    if (auto brush = icon->GetPropertyByNameInChain(STR("Brush")))
        brush->CopyCompleteValue(brush->ContainerPtrToValuePtr<void>(icon),
                                 brush->ContainerPtrToValuePtr<void>(icon_template));
    auto font = static_cast<RC::Unreal::FStructProperty*>(
        name->GetPropertyByNameInChain(STR("Font")));
    if (font && font->GetStruct().Get())
    {
        auto size = static_cast<RC::Unreal::FIntProperty*>(
            font->GetStruct().Get()->GetPropertyByNameInChain(STR("Size")));
        if (size)
            size->SetPropertyValue(size->ContainerPtrToValuePtr<void>(
                font->ContainerPtrToValuePtr<void>(name)), 14);
    }
    if (auto function = name->GetFunctionByNameInChain(STR("SetJustification")))
    {
        uint8_t center = 1;
        name->ProcessEvent(function, &center);
    }
    SetWidgetVisibility(icon, 4); // HitTestInvisible
    SetWidgetVisibility(name, 4);
}

void SetCanvasSlotAnchors(RC::Unreal::UObject* slot, UMGAnchors anchors)
{
    if (!IsObjectValid(slot))
        return;
    auto function = slot->GetFunctionByNameInChain(STR("SetAnchors"));
    if (function)
    {
        struct { UMGAnchors InAnchors; } params{anchors};
        slot->ProcessEvent(function, &params);
    }
}

void SetCanvasSlotZOrder(RC::Unreal::UObject* slot, int32_t z_order)
{
    if (!IsObjectValid(slot))
        return;
    auto function = slot->GetFunctionByNameInChain(STR("SetZOrder"));
    if (function)
    {
        struct { int32_t InZOrder; } params{z_order};
        slot->ProcessEvent(function, &params);
    }
}

bool GetCanvasSlotPosition(RC::Unreal::UObject* slot, UMGVector2D& position)
{
    if (!IsObjectValid(slot))
        return false;
    auto function = slot->GetFunctionByNameInChain(STR("GetPosition"));
    if (!function)
        return false;
    struct { UMGVector2D ReturnValue{}; } params{};
    slot->ProcessEvent(function, &params);
    position = params.ReturnValue;
    return std::isfinite(position.X) && std::isfinite(position.Y);
}

bool GetCanvasSlotSize(RC::Unreal::UObject* slot, UMGVector2D& size)
{
    if (!IsObjectValid(slot))
        return false;
    auto function = slot->GetFunctionByNameInChain(STR("GetSize"));
    if (!function)
        return false;
    struct { UMGVector2D ReturnValue{}; } params{};
    slot->ProcessEvent(function, &params);
    size = params.ReturnValue;
    return std::isfinite(size.X) && size.X > 0.0f &&
           std::isfinite(size.Y) && size.Y > 0.0f;
}

bool GetCanvasSlotAnchors(RC::Unreal::UObject* slot, UMGAnchors& anchors)
{
    if (!IsObjectValid(slot))
        return false;
    auto function = slot->GetFunctionByNameInChain(STR("GetAnchors"));
    if (!function)
        return false;
    struct { UMGAnchors ReturnValue{}; } params{};
    slot->ProcessEvent(function, &params);
    anchors = params.ReturnValue;
    return std::isfinite(anchors.Minimum.X) && std::isfinite(anchors.Minimum.Y) &&
           std::isfinite(anchors.Maximum.X) && std::isfinite(anchors.Maximum.Y);
}

bool GetCanvasSlotAlignment(RC::Unreal::UObject* slot, UMGVector2D& alignment)
{
    if (!IsObjectValid(slot))
        return false;
    auto function = slot->GetFunctionByNameInChain(STR("GetAlignment"));
    if (!function)
        return false;
    struct { UMGVector2D ReturnValue{}; } params{};
    slot->ProcessEvent(function, &params);
    alignment = params.ReturnValue;
    return std::isfinite(alignment.X) && std::isfinite(alignment.Y);
}

bool GetViewportMetrics(RC::Unreal::UObject* world_context,
                        UMGVector2D& size, float& scale)
{
    auto library = RC::Unreal::UObjectGlobals::FindObject(
        nullptr, nullptr, STR("/Script/UMG.Default__WidgetLayoutLibrary"));
    if (!IsObjectValid(library))
        return false;
    auto get_size = library->GetFunctionByNameInChain(STR("GetViewportSize"));
    auto get_scale = library->GetFunctionByNameInChain(STR("GetViewportScale"));
    if (!get_size || !get_scale)
        return false;
    struct
    {
        RC::Unreal::UObject* WorldContextObject{};
        UMGVector2D ReturnValue{};
    } size_params{world_context, {}};
    library->ProcessEvent(get_size, &size_params);
    struct
    {
        RC::Unreal::UObject* WorldContextObject{};
        float ReturnValue{};
    } scale_params{world_context, 0.0f};
    library->ProcessEvent(get_scale, &scale_params);
    size = size_params.ReturnValue;
    scale = scale_params.ReturnValue;
    return std::isfinite(size.X) && size.X > 0.0f && std::isfinite(scale) &&
           scale > 0.0f;
}

void SetTextBlockText(RC::Unreal::UObject* text_block,
                      const RC::StringType& text)
{
    if (!IsObjectValid(text_block))
        return;
    auto function = text_block->GetFunctionByNameInChain(STR("SetText"));
    if (!function)
        return;
    struct { RC::Unreal::FText InText; } params{RC::Unreal::FText(text.c_str())};
    text_block->ProcessEvent(function, &params);
}

bool SetStringPropertyIfChanged(RC::Unreal::UObject* object,
                                const wchar_t* name,
                                const RC::StringType& value)
{
    if (!IsObjectValid(object))
        return false;
    auto property = static_cast<RC::Unreal::FStrProperty*>(
        object->GetPropertyByNameInChain(name));
    if (!property)
        return false;
    auto storage = property->ContainerPtrToValuePtr<void>(object);
    if (!storage)
        return false;
    const auto& current = property->GetPropertyValue(storage);
    if (current.Len() == static_cast<int32_t>(value.size()) &&
        std::equal(value.begin(), value.end(), *current))
    {
        return false;
    }
    property->SetPropertyValue(storage, RC::Unreal::FString(value.c_str()));
    return true;
}

void SetStructFloatProperty(RC::Unreal::UStruct* struct_type,
                            void* struct_value,
                            const wchar_t* name,
                            float value)
{
    if (!struct_type || !struct_value)
        return;
    auto property = static_cast<RC::Unreal::FFloatProperty*>(
        struct_type->GetPropertyByNameInChain(name));
    if (!property)
        return;
    if (auto storage = property->ContainerPtrToValuePtr<void>(struct_value))
        property->SetPropertyValue(storage, value);
}

void SetStructByteProperty(RC::Unreal::UStruct* struct_type,
                           void* struct_value,
                           const wchar_t* name,
                           uint8_t value)
{
    if (!struct_type || !struct_value)
        return;
    auto property = static_cast<RC::Unreal::FByteProperty*>(
        struct_type->GetPropertyByNameInChain(name));
    if (!property)
        return;
    if (auto storage = property->ContainerPtrToValuePtr<void>(struct_value))
        property->SetPropertyValue(storage, value);
}

void SetTextBlockFontSize(RC::Unreal::UObject* text, int32_t size)
{
    auto font = static_cast<RC::Unreal::FStructProperty*>(
        text ? text->GetPropertyByNameInChain(STR("Font")) : nullptr);
    if (!font || !font->GetStruct().Get())
        return;
    auto storage = font->ContainerPtrToValuePtr<void>(text);
    auto font_size = static_cast<RC::Unreal::FIntProperty*>(
        font->GetStruct().Get()->GetPropertyByNameInChain(STR("Size")));
    auto set_font = text->GetFunctionByNameInChain(STR("SetFont"));
    auto parameter = static_cast<RC::Unreal::FStructProperty*>(
        set_font ? set_font->GetPropertyByNameInChain(STR("InFontInfo")) : nullptr);
    if (!storage || !font_size || !set_font || !parameter ||
        !parameter->HasAnyPropertyFlags(RC::Unreal::CPF_Parm) ||
        !parameter->GetStruct().Get())
        return;

    // Use the reflected parameter's actual offset and lifetime. SetFont owns
    // the live Slate invalidation; changing the backing UPROPERTY alone does
    // not reliably repaint a constructed widget.
    const size_t parameter_size = static_cast<size_t>(parameter->GetOffset_Internal()) +
                                  static_cast<size_t>(parameter->GetSize());
    std::vector<uint8_t> params(parameter_size);
    auto parameter_value = parameter->ContainerPtrToValuePtr<void>(params.data());
    parameter->InitializeValue(parameter_value);
    font->CopyCompleteValue(parameter_value, storage);
    auto parameter_size_property = static_cast<RC::Unreal::FIntProperty*>(
        parameter->GetStruct().Get()->GetPropertyByNameInChain(STR("Size")));
    if (!parameter_size_property)
    {
        parameter->DestroyValue(parameter_value);
        return;
    }
    parameter_size_property->SetPropertyValue(
        parameter_size_property->ContainerPtrToValuePtr<void>(parameter_value), size);
    text->ProcessEvent(set_font, params.data());
    parameter->DestroyValue(parameter_value);
}

void SetTextBlockColor(RC::Unreal::UObject* text, float red, float green,
                       float blue, float alpha)
{
    auto slate_color = static_cast<RC::Unreal::FStructProperty*>(
        text ? text->GetPropertyByNameInChain(STR("ColorAndOpacity")) : nullptr);
    if (!slate_color || !slate_color->GetStruct().Get())
        return;
    auto slate_value = slate_color->ContainerPtrToValuePtr<void>(text);
    auto specified_color = static_cast<RC::Unreal::FStructProperty*>(
        slate_color->GetStruct().Get()->GetPropertyByNameInChain(STR("SpecifiedColor")));
    auto set_color = text->GetFunctionByNameInChain(STR("SetColorAndOpacity"));
    auto parameter = static_cast<RC::Unreal::FStructProperty*>(
        set_color ? set_color->GetPropertyByNameInChain(STR("InColorAndOpacity")) : nullptr);
    if (!slate_value || !specified_color || !specified_color->GetStruct().Get() ||
        !set_color || !parameter ||
        !parameter->HasAnyPropertyFlags(RC::Unreal::CPF_Parm) ||
        !parameter->GetStruct().Get())
        return;
    const size_t parameter_size = static_cast<size_t>(parameter->GetOffset_Internal()) +
                                  static_cast<size_t>(parameter->GetSize());
    std::vector<uint8_t> params(parameter_size);
    auto parameter_value = parameter->ContainerPtrToValuePtr<void>(params.data());
    parameter->InitializeValue(parameter_value);
    slate_color->CopyCompleteValue(parameter_value, slate_value);
    auto parameter_color = static_cast<RC::Unreal::FStructProperty*>(
        parameter->GetStruct().Get()->GetPropertyByNameInChain(STR("SpecifiedColor")));
    if (!parameter_color || !parameter_color->GetStruct().Get())
    {
        parameter->DestroyValue(parameter_value);
        return;
    }
    auto color_value = parameter_color->ContainerPtrToValuePtr<void>(parameter_value);
    auto color_struct = parameter_color->GetStruct().Get();
    SetStructFloatProperty(color_struct, color_value, STR("R"), red);
    SetStructFloatProperty(color_struct, color_value, STR("G"), green);
    SetStructFloatProperty(color_struct, color_value, STR("B"), blue);
    SetStructFloatProperty(color_struct, color_value, STR("A"), alpha);
    // FSlateColor can instead inherit the parent foreground color, which is
    // how the ghost label remains red even with a white SpecifiedColor.  The
    // native enum value 0 is UseColor_Specified in UE 4.26.
    SetStructByteProperty(parameter->GetStruct().Get(), parameter_value,
                          STR("ColorUseRule"), 0);
    text->ProcessEvent(set_color, params.data());
    parameter->DestroyValue(parameter_value);
}

void SetWidgetRenderOpacity(RC::Unreal::UObject* widget, float opacity)
{
    if (!IsObjectValid(widget))
        return;
    auto function = widget->GetFunctionByNameInChain(STR("SetRenderOpacity"));
    if (function)
        widget->ProcessEvent(function, &opacity);
}

void SetWidgetComponentTintWhite(RC::Unreal::UObject* widget_component)
{
    if (!IsObjectValid(widget_component))
        return;
    auto source = static_cast<RC::Unreal::FStructProperty*>(
        widget_component->GetPropertyByNameInChain(STR("TintColorAndOpacity")));
    auto function = widget_component->GetFunctionByNameInChain(
        STR("SetTintColorAndOpacity"));
    auto parameter = static_cast<RC::Unreal::FStructProperty*>(
        function ? function->GetPropertyByNameInChain(
            STR("NewTintColorAndOpacity")) : nullptr);
    auto source_value = source
        ? source->ContainerPtrToValuePtr<void>(widget_component) : nullptr;
    if (!source || !source_value || !function || !parameter ||
        !parameter->HasAnyPropertyFlags(RC::Unreal::CPF_Parm) ||
        !parameter->GetStruct().Get())
    {
        return;
    }

    // ghostWidgetMat multiplies SlateUI by this component tint.  Feed white
    // through the native setter so the UMG text's white color reaches screen.
    const size_t parameter_size = static_cast<size_t>(parameter->GetOffset_Internal()) +
                                  static_cast<size_t>(parameter->GetSize());
    std::vector<uint8_t> params(parameter_size);
    auto parameter_value = parameter->ContainerPtrToValuePtr<void>(params.data());
    parameter->InitializeValue(parameter_value);
    source->CopyCompleteValue(parameter_value, source_value);
    auto color_struct = parameter->GetStruct().Get();
    SetStructFloatProperty(color_struct, parameter_value, STR("R"), 1.0f);
    SetStructFloatProperty(color_struct, parameter_value, STR("G"), 1.0f);
    SetStructFloatProperty(color_struct, parameter_value, STR("B"), 1.0f);
    SetStructFloatProperty(color_struct, parameter_value, STR("A"), 1.0f);
    widget_component->ProcessEvent(function, params.data());
    parameter->DestroyValue(parameter_value);
}

// ghostCar_C already provides a screen-space WidgetComponent at Z=140 with
// ghost3DWidget_C.displayText.  Reuse it for multiplayer identities instead
// of adding a second, world-space UI implementation.  Callers only pass
// spawned remote ghosts; the local car never reaches this helper.
void SetRemoteGhostDisplayName(RC::Unreal::UObject* remote_ghost,
                               const std::string& display_name,
                               bool force_style = false)
{
    if (!IsObjectValid(remote_ghost) || display_name.empty())
        return;
    auto widget_component = GetObjectProperty(remote_ghost, STR("Widget"));
    if (!IsObjectValid(widget_component))
        return;

    auto get_widget = widget_component->GetFunctionByNameInChain(STR("GetWidget"));
    if (!get_widget)
        return;
    struct { RC::Unreal::UObject* ReturnValue{}; } params{};
    widget_component->ProcessEvent(get_widget, &params);
    auto text = GetObjectProperty(params.ReturnValue, STR("displayText"));
    if (!IsObjectValid(text))
        return;

    const auto native_name = Utf8ToEngineString(display_name);
    const bool name_changed = SetStringPropertyIfChanged(
        remote_ghost, STR("PlayerDisplayName"), native_name);
    auto rank_icon_box = GetObjectProperty(params.ReturnValue, STR("iconScaleBox"));
    uint8_t rank_icon_visibility{};
    const bool needs_style = force_style || name_changed ||
        !GetWidgetVisibility(rank_icon_box, rank_icon_visibility) ||
        rank_icon_visibility != 1; // Collapsed
    if (name_changed || needs_style)
    {
        SetTextBlockText(text, native_name);
    }
    if (needs_style)
    {
        // ghost3DWidget_C is a leaderboard badge by default: a 62px amber
        // name plus a top-rank icon.  A multiplayer tag is deliberately just
        // a compact, opaque white name.
        SetWidgetVisibility(rank_icon_box, 1); // Collapsed hides its topIcon too.
        SetWidgetVisibility(GetObjectProperty(params.ReturnValue, STR("topIcon")), 1);
        SetTextBlockFontSize(text, 20);
        SetTextBlockColor(text, 1.0f, 1.0f, 1.0f, 1.0f);
        if (auto function = text->GetFunctionByNameInChain(STR("SetJustification")))
        {
            uint8_t center = 1;
            text->ProcessEvent(function, &center);
        }
        SetWidgetRenderOpacity(params.ReturnValue, 1.0f);
        SetWidgetComponentTintWhite(widget_component);
    }
    SetSceneComponentVisibility(widget_component, true);
}

bool EqualsIgnoreCase(const RC::StringType& value, const wchar_t* expected)
{
    size_t expected_length = 0;
    while (expected[expected_length] != L'\0')
        ++expected_length;
    if (value.size() != expected_length)
        return false;
    for (size_t index = 0; index < expected_length; ++index)
    {
        const auto lower_ascii = [](wchar_t character) {
            return character >= L'A' && character <= L'Z'
                ? static_cast<wchar_t>(character - L'A' + L'a')
                : character;
        };
        if (lower_ascii(value[index]) != lower_ascii(expected[index]))
            return false;
    }
    return true;
}

WorldOrigin GetWorldOrigin(RC::Unreal::UObject *world_context)
{
    WorldOrigin result{};
    auto gameplay_statics = RC::Unreal::UObjectGlobals::FindObject(
        nullptr, nullptr, STR("/Script/Engine.Default__GameplayStatics"));
    if (!gameplay_statics)
        return result;

    auto function = gameplay_statics->GetFunctionByNameInChain(STR("GetWorldOriginLocation"));
    if (!function)
        return result;

    struct
    {
        RC::Unreal::UObject *WorldContextObject;
        WorldOrigin ReturnValue;
    } params{world_context, {}};
    gameplay_statics->ProcessEvent(function, &params);
    return params.ReturnValue;
}

void RefreshLifetime(RC::Unreal::AActor* actor)
{
    auto function = actor->GetFunctionByNameInChain(STR("SetLifeSpan"));
    if (function) {
        struct { float InLifespan; } params{4.0f};
        actor->ProcessEvent(function, &params);
    }
}

bool IsLocallyPaused(RC::Unreal::UObject* world)
{
    auto library = RC::Unreal::UObjectGlobals::FindObject(
        nullptr, nullptr, STR("/Script/Engine.Default__GameplayStatics"));
    auto function = library ? library->GetFunctionByNameInChain(STR("IsGamePaused")) : nullptr;
    if (!function) return false;
    struct { RC::Unreal::UObject* WorldContextObject; bool ReturnValue; } params{world, false};
    library->ProcessEvent(function, &params);
    return params.ReturnValue;
}

RC::Unreal::AActor* FinishRemoteSpawn(RC::Unreal::AActor* actor,
                                     const RC::Unreal::FTransform& transform)
{
    auto library = RC::Unreal::UObjectGlobals::FindObject(
        nullptr, nullptr, STR("/Script/Engine.Default__GameplayStatics"));
    auto function = library ? library->GetFunctionByNameInChain(STR("FinishSpawningActor")) : nullptr;
    if (!function) return nullptr;
    // Neodash 4.26 uses a 48-byte transform. The SDK's generic FTransform
    // reserves 96 bytes, which shifts ReturnValue and loses the spawned actor.
    struct Params {
        RC::Unreal::AActor* Actor;
        RC::Unreal::FTransform_AsPre500 SpawnTransform;
        RC::Unreal::AActor* ReturnValue{};
    } params{};
    static_assert(offsetof(Params, SpawnTransform) == 0x10);
    static_assert(offsetof(Params, ReturnValue) == 0x40);
    params.Actor = actor;
    params.SpawnTransform = transform;
    library->ProcessEvent(function, &params);
    return params.ReturnValue;
}
}

auto EntityManager::update_status(const RC::StringType& status) -> void
{
    m_game_status.level_name = m_active_level_name;
    m_game_status.status = status;
    if (m_deleter_disabled)
        m_game_status.status += STR(" | Deleter disabled");
    if (m_deleter_enable_pending)
        m_game_status.status += STR(" | Restart to enable deleter");
    if (m_timer_disabled)
        m_game_status.status += STR(" | Timer disabled");
    if (m_practice_run_tainted)
        m_game_status.status += STR(" | Practice run; leaderboard off");
    m_game_status.gameplay_ready = m_gameplay_ready;
    m_game_status.remote_visible_count = 0;
    for (const auto& [player_id, actor] : m_remote_players)
    {
        (void)player_id;
        if (IsObjectValid(actor.Get()))
            ++m_game_status.remote_visible_count;
    }
}

EntityManager::~EntityManager()
{
    // The mod can unload off the game thread.  Only callback IDs are used
    // here; restoring or dereferencing UObjects is left to update().
    if (m_process_internal_hook_id != RC::Unreal::Hook::ERROR_ID)
        RC::Unreal::Hook::UnregisterCallback(m_process_internal_hook_id);
    if (m_process_local_script_hook_id != RC::Unreal::Hook::ERROR_ID)
        RC::Unreal::Hook::UnregisterCallback(m_process_local_script_hook_id);
    m_active_network = nullptr;
}

auto EntityManager::on_local_restart() -> void
{
    m_discard_local_correction = true;
    disable_remote_contacts();
    m_local_collision.restore_local();
    m_practice_run_tainted = false;
    m_bump_needs_rearm = true;
    m_bump_allowance = 300.0f;
    if (m_deleter_enable_pending)
    {
        SetBoolProperty(m_deleter_controller.Get(), STR("ambienceMode"), m_deleter_original_ambience);
        m_deleter_controller.Reset();
        m_deleter_mode_captured = false;
        m_deleter_enable_pending = false;
        m_deleter_disabled = false;
        RC::Output::send<RC::LogLevel::Normal>(STR("[RunwayMP-Entity] Deleter re-enabled at native restart.\n"));
    }
}

auto EntityManager::set_local_input(RC::Unreal::UObject* car, RC::Unreal::UObject* controller, bool enabled) -> void
{
    if (!IsObjectValid(car) || !IsObjectValid(controller)) return;
    auto function = car->GetFunctionByNameInChain(enabled ? STR("EnableInput") : STR("DisableInput"));
    // APlayerController* is the sole reflected argument on this native actor
    // call. Verify the runtime parameter size rather than trusting SDK layout.
    if (!function || function->GetParmsSize() != sizeof(void*)) return;
    struct Params { RC::Unreal::UObject* PlayerController{}; } params{controller};
    car->ProcessEvent(function, &params);
    m_managed_input_car = enabled ? nullptr : car;
    m_managed_input_controller = enabled ? nullptr : controller;
}

auto EntityManager::apply_managed_spawn(NetworkManager& net_mgr, RC::Unreal::UObject* world,
                                        RC::Unreal::UObject* car, RC::Unreal::UObject* controller) -> void
{
    RunwayProtocol::SpawnGrantPacket grant{};
    if (net_mgr.take_spawn_grant(grant)) { m_pending_managed_spawn = grant; m_has_pending_managed_spawn = true; }
    if (!m_has_pending_managed_spawn) return;
    grant = m_pending_managed_spawn;
    const auto& approved = net_mgr.approved_map();
    if (grant.map_epoch != m_current_map_epoch || grant.round_id != net_mgr.round_id() ||
        grant.spawn_generation != net_mgr.spawn_generation()) {
        // This was issued for an old map/round/generation. Retaining it would
        // allow a delayed reliable packet to reset the current local car.
        m_has_pending_managed_spawn = false;
        return;
    }
    if (!IsObjectValid(world) || !IsObjectValid(car) || !approved.content_verified ||
        !approved.start_anchor_verified || !m_native_start_anchor_verified ||
        approved.id != net_mgr.get_session_map()) {
        RC::Output::send<RC::LogLevel::Error>(STR("[RunwayMP-Entity] Discarded spawn grant without verified local map content.\n"));
        return;
    }
    // Rebuild the native car only after the server has granted a generation.
    // The hook permits this one call without reporting another retry/death.
    if (m_reset_round != grant.round_id ||
        m_reset_spawn_generation != grant.spawn_generation) {
        auto mode = m_game_mode.Get(); auto reset = IsObjectValid(mode) ? mode->GetFunctionByNameInChain(STR("LevelReset")) : nullptr;
        if (!reset || reset->GetParmsSize() != 0) return;
        m_allow_managed_reset = true;
        mode->ProcessEvent(reset, nullptr);
        m_allow_managed_reset = false;
        m_reset_round = grant.round_id;
        m_reset_spawn_generation = grant.spawn_generation;
        return;
    }
    const auto origin = GetWorldOrigin(world);
    auto actor = static_cast<RC::Unreal::AActor*>(car);
    RC::Unreal::FHitResult hit{};
    const RC::Unreal::FVector location{static_cast<double>(grant.origin_x) + grant.pos_x - origin.X,
                                        static_cast<double>(grant.origin_y) + grant.pos_y - origin.Y,
                                        static_cast<double>(grant.origin_z) + grant.pos_z - origin.Z};
    disable_remote_contacts();
    RC::Unreal::FRotator rotation{grant.pitch, grant.yaw, grant.roll};
    if (!actor->K2_SetActorLocationAndRotation(location, rotation, false, hit, true)) return;
    // UE4.26 exposes this exact 16-byte signature on primitive components.
    // Do not issue a guessed velocity call on another build.
    if (auto root = GetObjectProperty(car, STR("RootComponent"))) {
        const auto clear_velocity = [root](const RC::StringType& name) {
            if (auto function = root->GetFunctionByNameInChain(name.c_str());
                function && function->GetParmsSize() == 16) {
            struct VelocityParams { float X{}, Y{}, Z{}; bool AddToCurrent{}; uint8_t Padding[3]{}; } velocity{};
                root->ProcessEvent(function, &velocity);
            }
        };
        // UE4.26 exposes these exact primitive-component signatures. Both
        // values must be cleared because LevelReset alone can retain angular
        // spin across a same-map respawn on some car states.
        clear_velocity(STR("SetAllPhysicsLinearVelocity"));
        clear_velocity(STR("SetAllPhysicsAngularVelocityInDegrees"));
    }
    m_authorized_round = grant.round_id;
    m_authorized_spawn_generation = grant.spawn_generation;
    set_local_input(car, controller, net_mgr.start_allowed());
    m_managed_input_held = !net_mgr.start_allowed();
    m_discard_local_correction = true;
    disable_remote_contacts();
    m_local_collision.restore_local();
    m_has_pending_managed_spawn = false;
}

auto EntityManager::request_managed_travel(NetworkManager& net_mgr,
                                           RC::Unreal::UObject* current_world) -> bool
{
    const auto& approved = net_mgr.approved_map();
    if (!net_mgr.is_managed_match() || !net_mgr.has_session() || !IsObjectValid(current_world) ||
        !approved.content_verified || approved.native_id.empty() || approved.native_path.empty() ||
        approved.id != net_mgr.get_session_map()) return false;
    auto instance = m_game_instance.Get();
    if (!IsObjectValid(instance)) { GetCurrentLevelName(m_game_instance); instance = m_game_instance.Get(); }
    if (!IsObjectValid(instance)) return false;
    bool loading{};
    if (!GetBoolProperty(instance, STR("isLoadingLevel"), loading)) return false;
    if (loading) return true;
    const auto now = Clock::now();
    if (now < m_next_managed_travel_attempt) return true;
    m_next_managed_travel_attempt = now + std::chrono::seconds(3);

    auto loader_class = RC::Unreal::UObjectGlobals::StaticFindObject<RC::Unreal::UClass*>(
        nullptr, nullptr, STR("/Game/mapSaveAndLoad/mapSaverAndLoader.mapSaverAndLoader_C"));
    auto switch_mode = instance->GetFunctionByNameInChain(STR("switchGameMode"));
    auto current_level_base = instance->GetPropertyByNameInChain(STR("currentlLevelID"));
    auto current_level = current_level_base && current_level_base->IsA<RC::Unreal::FStructProperty>()
        ? static_cast<RC::Unreal::FStructProperty*>(current_level_base) : nullptr;
    if (!loader_class || !switch_mode || switch_mode->GetParmsSize() != 1 || !current_level) return false;
    const RC::Unreal::FTransform transform{RC::Unreal::FRotator{}.Quaternion(),
        RC::Unreal::FVector{}, RC::Unreal::FVector{1, 1, 1}};
    auto actor = RC::Unreal::UGameplayStatics::BeginDeferredActorSpawnFromClass(
        current_world, loader_class, transform, RC::Unreal::ESpawnActorCollisionHandlingMethod::AlwaysSpawn);
    if (!IsObjectValid(actor)) return false;
    auto loader = FinishRemoteSpawn(actor, transform);
    if (!IsObjectValid(loader)) { actor->K2_DestroyActor(); return false; }
    auto function = loader->GetFunctionByNameInChain(STR("loadLevelFromIndexOrName"));
    ReflectedParameters parameters(function);
    auto data = parameters.data();
    auto name = function ? function->GetPropertyByNameInChain(STR("levelName")) : nullptr;
    auto level = function ? function->GetPropertyByNameInChain(STR("levelId")) : nullptr;
    if (!data || !name || !name->IsA<RC::Unreal::FStrProperty>() ||
        !level || !level->IsA<RC::Unreal::FStructProperty>() ||
        static_cast<RC::Unreal::FStructProperty*>(level)->GetStruct().Get() != current_level->GetStruct().Get() ||
        !PrepareNativeLevelId(instance, approved, static_cast<RC::Unreal::FStructProperty*>(level),
            level->ContainerPtrToValuePtr<void>(data))) {
        loader->K2_DestroyActor(); return false;
    }
    const auto native_name = Utf8ToEngineString(approved.native_id);
    static_cast<RC::Unreal::FStrProperty*>(name)->SetPropertyValue(
        name->ContainerPtrToValuePtr<void>(data), RC::Unreal::FString(native_name.c_str()));
    // Same entrypoint as levelBrowserCard.startLevel: the native resolver
    // removes the old track or streams playMap2 with playerHUD2, then loads CSV.
    // Mode 3 is the native browser's driving mode. Never guess a cooked map path.
    m_native_start_anchor_verified = false;
    net_mgr.set_native_start_anchor_verified(false);
    m_managed_travel_target = approved.native_id + ":" + approved.content_hash;
    m_native_load_in_progress = true;
    m_native_load_timed_out = false;
    m_native_load_epoch = net_mgr.get_session_epoch();
    m_native_load_deadline = now + std::chrono::seconds(15);
    m_gameplay_ready = false;
    loader->ProcessEvent(function, data);
    // The loader may destroy itself after the load; use validity before cleanup.
    if (IsObjectValid(loader)) loader->K2_DestroyActor();
    // Preserve the cooked browser's ordering: resolve/load first, then switch
    // mode and reapply its selected level ID after that transition.
    uint8_t browser_driving = 3;
    instance->ProcessEvent(switch_mode, &browser_driving);
    current_level->CopyCompleteValue(current_level->ContainerPtrToValuePtr<void>(instance),
        level->ContainerPtrToValuePtr<void>(data));
    RC::Output::send(STR("[RunwayMP-Entity] Requested verified native map: {}.\n"), native_name);
    return true;
}

bool EntityManager::native_loading_reset_allowed()
{
    if (!m_native_load_in_progress || m_gameplay_ready || !m_active_network ||
        GetCurrentThreadId() != m_game_thread_id || Clock::now() >= m_native_load_deadline ||
        !m_active_network->is_managed_match() || !m_active_network->has_session() ||
        m_native_load_epoch != m_active_network->get_session_epoch()) {
        m_native_load_in_progress = false;
        return false;
    }
    const auto& map = m_active_network->approved_map();
    if (!map.content_verified || map.id != m_active_network->get_session_map() ||
        m_managed_travel_target != map.native_id + ":" + map.content_hash) {
        m_native_load_in_progress = false;
        return false;
    }
    bool loading{};
    auto instance = m_game_instance.Get();
    if (!GetBoolProperty(instance, STR("isLoadingLevel"), loading) || !loading) return false;
    auto base = instance->GetPropertyByNameInChain(STR("currentlLevelID"));
    return base && base->IsA<RC::Unreal::FStructProperty>() &&
        LevelIdMatches(static_cast<RC::Unreal::FStructProperty*>(base),
            base->ContainerPtrToValuePtr<void>(instance), map.native_id);
}

auto EntityManager::verify_native_start_anchor(NetworkManager& net_mgr,
                                                RC::Unreal::UObject* current_world) -> bool
{
    if (!net_mgr.is_managed_match() || !IsObjectValid(current_world) ||
        !net_mgr.approved_map().content_verified ||
        !net_mgr.approved_map().expected_start_present ||
        net_mgr.approved_map().id != net_mgr.get_session_map())
        return false;
    const auto now = Clock::now();
    if (m_native_start_anchor_verified)
        return true;
    if (now < m_next_start_anchor_check)
        return false;
    m_next_start_anchor_check = now + DiscoveryInterval;

    auto start_line = RC::Unreal::UObjectGlobals::FindFirstOf(STR("startLine_C"));
    if (!IsObjectValid(start_line) || start_line->GetWorld() != current_world)
        return false;
    auto calculate = start_line->GetFunctionByNameInChain(STR("calculateSpawnLocation"));
    if (!calculate || calculate->GetPropertiesSize() != 24)
        return false;
    struct NativeVector { float x{}, y{}, z{}; } location, rotation;
    // The function's two OutParms are backed by its reflected parameter
    // storage. Use that storage rather than a guessed SDK FVector ABI.
    ReflectedParameters parameters(calculate);
    auto data = parameters.data();
    auto location_base = calculate->GetPropertyByNameInChain(STR("spawnLocation"));
    auto rotation_base = calculate->GetPropertyByNameInChain(STR("spawnRotation"));
    auto location_property = location_base && location_base->IsA<RC::Unreal::FStructProperty>()
        ? static_cast<RC::Unreal::FStructProperty*>(location_base) : nullptr;
    auto rotation_property = rotation_base && rotation_base->IsA<RC::Unreal::FStructProperty>()
        ? static_cast<RC::Unreal::FStructProperty*>(rotation_base) : nullptr;
    if (!data || !location_property || !rotation_property ||
        location_property->GetElementSize() != sizeof(location) ||
        rotation_property->GetElementSize() != sizeof(rotation))
        return false;
    // ProcessEvent must receive the initialized buffer, then its out values
    // can be inspected. Calling with nullptr would discard the anchor.
    start_line->ProcessEvent(calculate, data);
    auto location_value = location_property->ContainerPtrToValuePtr<void>(data);
    auto rotation_value = rotation_property->ContainerPtrToValuePtr<void>(data);
    if (!location_value || !rotation_value)
        return false;
    std::memcpy(&location, location_value, sizeof(location));
    std::memcpy(&rotation, rotation_value, sizeof(rotation));
    if (!std::isfinite(location.x) || !std::isfinite(location.y) || !std::isfinite(location.z) ||
        !std::isfinite(rotation.x) || !std::isfinite(rotation.y) || !std::isfinite(rotation.z))
        return false;
    const auto& approved = net_mgr.approved_map();
    if (!std::isfinite(approved.expected_start_x) || !std::isfinite(approved.expected_start_y) ||
        !std::isfinite(approved.expected_start_z) || !std::isfinite(approved.expected_pitch) ||
        !std::isfinite(approved.expected_yaw) || !std::isfinite(approved.expected_roll))
        return false;
    const auto origin = GetWorldOrigin(current_world);
    const auto anchor_key = approved.native_id + ":" + approved.content_hash;
    if (m_reported_native_anchor != anchor_key) {
        m_reported_native_anchor = anchor_key;
        RC::Output::send(STR("[RunwayMP-Entity] Native start {}: position [{}, {}, {}], rotation [{}, {}, {}].\n"),
            ToEngineString(approved.native_id), location.x + origin.X, location.y + origin.Y,
            location.z + origin.Z, rotation.x, rotation.y, rotation.z);
    }
    const auto position_error = std::sqrt(
        std::pow(location.x + origin.X - approved.expected_start_x, 2.0f) +
        std::pow(location.y + origin.Y - approved.expected_start_y, 2.0f) +
        std::pow(location.z + origin.Z - approved.expected_start_z, 2.0f));
    const auto angle_error = [](float actual, float expected) {
        return std::abs(std::remainder(actual - expected, 360.0f));
    };
    // This compares the immutable catalog's absolute start anchor against
    // the local rebased world. A small tolerance covers native car placement;
    // it does not authorize a different track with a similarly named level.
    if (!std::isfinite(position_error) || position_error > 500.0f ||
        angle_error(rotation.x, approved.expected_pitch) > 15.0f ||
        angle_error(rotation.y, approved.expected_yaw) > 15.0f ||
        angle_error(rotation.z, approved.expected_roll) > 15.0f)
        return false;
    m_native_start_anchor_verified = true;
    net_mgr.set_native_start_anchor_verified(true);
    return true;
}

bool EntityManager::override_level_motion(RC::Unreal::UObject* actor, const RC::StringType& function_name)
{
    if (function_name != STR("calculateNewAlpha") && function_name != STR("ReceiveTick") &&
        function_name != STR("updateLocation")) return false;
    if (GetCurrentThreadId() != m_game_thread_id || !m_sync_active ||
        m_shared_level_seconds < 0 || !IsObjectValid(actor) ||
        actor->GetWorld() != m_current_world.Get()) return false;
    const double age = std::chrono::duration<double>(Clock::now() - m_shared_level_sample).count();
    if (age < 0 || age > 1.5) return false;
    bool keep_native = false;
    if (!LevelStateSync::override_motion(actor, function_name, m_shared_level_seconds + age, keep_native)) return false;
    m_practice_run_tainted = true;
    const auto class_name = actor->GetClassPrivate()->GetName();
    const uint8_t kind = class_name == STR("piston_C") ? 1 : class_name == STR("rotor_C") ? 4 :
        class_name == STR("beamTrap_C") ? 8 : 2;
    if ((m_reported_level_motion & kind) == 0)
    {
        m_reported_level_motion |= kind;
        RC::Output::send(STR("[RunwayMP-Level] {} now follows server level time.\n"), actor->GetClassPrivate()->GetName());
    }
    return !keep_native;
}

auto EntityManager::ensure_integrity_hooks() -> void
{
    RC::Unreal::Hook::FCallbackOptions options{};
    options.OwnerModName = STR("RunwayMP");
    if (m_process_internal_hook_id == RC::Unreal::Hook::ERROR_ID)
    {
        options.HookName = STR("ProtectPracticeProcessInternal");
        m_process_internal_hook_id =
            RC::Unreal::Hook::RegisterProcessInternalPreCallback(
                [this](auto& callback_data, RC::Unreal::UObject* context,
                       RC::Unreal::FFrame& stack, void*) {
                    auto function = stack.Node();
                    if (!function)
                        function = stack.CurrentNativeFunction();
                    if (!function)
                        return;
                    const auto function_name = function->GetName();
                    if (override_level_motion(context, function_name))
                    {
                        callback_data.PreventOriginalFunctionCall();
                        return;
                    }
                    if (EqualsIgnoreCase(function_name, L"InpActEvt_pause_K2Node_InputActionEvent_1") &&
                        IsObjectValid(context) &&
                        EqualsIgnoreCase(context->GetClassPrivate()->GetName(), L"PC_MainMenu_C") &&
                        m_active_network && m_active_network->is_managed_match() &&
                        m_active_network->start_allowed())
                    {
                        m_request_race_menu = true;
                        callback_data.PreventOriginalFunctionCall();
                        return;
                    }
                    if (EqualsIgnoreCase(function_name, L"LevelReset") &&
                        IsObjectValid(context) &&
                        EqualsIgnoreCase(context->GetClassPrivate()->GetName(),
                                         L"GameModeSinglePlayer_C"))
                    {
                        if (m_active_network && m_active_network->is_managed_match()) {
                            if (!m_allow_managed_reset && !native_loading_reset_allowed()) { if (m_active_network->is_one_life_match()) m_active_network->report_death(); else m_active_network->request_retry(); callback_data.PreventOriginalFunctionCall(); return; }
                        }
                        on_local_restart();
                        RC::Output::send<RC::LogLevel::Error>(
                            STR("[RunwayMP-Entity] Restart observed (ProcessInternal).\n"));
                        return;
                    }
                    if (EqualsIgnoreCase(function_name, L"playerMapFinish") &&
                        IsObjectValid(context) && EqualsIgnoreCase(context->GetClassPrivate()->GetName(), L"GameModeSinglePlayer_C") &&
                        m_active_network && m_active_network->is_managed_match())
                    {
                        m_active_network->report_finish();
                        callback_data.PreventOriginalFunctionCall();
                        return;
                    }
                    if (m_practice_run_tainted &&
                        EqualsIgnoreCase(function_name, L"submitMapFinishTime") &&
                        IsObjectValid(context) &&
                        EqualsIgnoreCase(context->GetClassPrivate()->GetName(),
                                         L"leaderboardManager_C"))
                    {
                        callback_data.PreventOriginalFunctionCall();
                        RC::Output::send<RC::LogLevel::Error>(
                            STR("[RunwayMP-Entity] Blocked practice leaderboard submission (ProcessInternal).\n"));
                    }
                }, options);
    }
    if (m_process_local_script_hook_id == RC::Unreal::Hook::ERROR_ID)
    {
        options.HookName = STR("ObservePracticeScriptCalls");
        m_process_local_script_hook_id =
            RC::Unreal::Hook::RegisterProcessLocalScriptFunctionPreCallback(
                [this](auto& callback_data, RC::Unreal::UObject* context,
                       RC::Unreal::FFrame& stack, void*) {
                    auto function = stack.Node();
                    if (!function)
                        function = stack.CurrentNativeFunction();
                    if (!function)
                        return;
                    const auto function_name = function->GetName();
                    if (override_level_motion(context, function_name))
                    {
                        callback_data.PreventOriginalFunctionCall();
                        return;
                    }
                    if (EqualsIgnoreCase(function_name, L"InpActEvt_pause_K2Node_InputActionEvent_1") &&
                        IsObjectValid(context) &&
                        EqualsIgnoreCase(context->GetClassPrivate()->GetName(), L"PC_MainMenu_C") &&
                        m_active_network && m_active_network->is_managed_match() &&
                        m_active_network->start_allowed())
                    {
                        m_request_race_menu = true;
                        callback_data.PreventOriginalFunctionCall();
                        return;
                    }
                    if (EqualsIgnoreCase(function_name, L"LevelReset") &&
                        IsObjectValid(context) &&
                        EqualsIgnoreCase(context->GetClassPrivate()->GetName(),
                                         L"GameModeSinglePlayer_C"))
                    {
                        if (m_active_network && m_active_network->is_managed_match()) {
                            if (!m_allow_managed_reset && !native_loading_reset_allowed()) { if (m_active_network->is_one_life_match()) m_active_network->report_death(); else m_active_network->request_retry(); callback_data.PreventOriginalFunctionCall(); return; }
                        }
                        on_local_restart();
                        RC::Output::send<RC::LogLevel::Error>(
                            STR("[RunwayMP-Entity] Restart observed (script VM).\n"));
                        return;
                    }
                    if (EqualsIgnoreCase(function_name, L"playerMapFinish") &&
                        IsObjectValid(context) && EqualsIgnoreCase(context->GetClassPrivate()->GetName(), L"GameModeSinglePlayer_C") &&
                        m_active_network && m_active_network->is_managed_match())
                    {
                        m_active_network->report_finish();
                        callback_data.PreventOriginalFunctionCall();
                        return;
                    }
                    if (m_practice_run_tainted &&
                        EqualsIgnoreCase(function_name, L"submitMapFinishTime") &&
                        IsObjectValid(context) &&
                        EqualsIgnoreCase(context->GetClassPrivate()->GetName(),
                                         L"leaderboardManager_C"))
                    {
                        callback_data.PreventOriginalFunctionCall();
                        RC::Output::send<RC::LogLevel::Error>(
                            STR("[RunwayMP-Entity] Blocked practice leaderboard submission (script VM).\n"));
                    }
                }, options);
    }

}

auto EntityManager::restore_server_rules(bool restore_timer_values) -> void
{
    // Returning to normal rules in the same run must not bring the deletion
    // wall forward through the player's road. Native reset rebuilds it safely.
    if (restore_timer_values && m_deleter_mode_captured &&
        IsObjectValid(m_deleter_controller.Get()))
        m_deleter_enable_pending = true;
    else
    {
        m_deleter_controller.Reset();
        m_deleter_mode_captured = false;
        m_deleter_enable_pending = false;
        m_deleter_disabled = false;
    }

    auto timer_instance = m_timer_game_instance.Get();
    if (restore_timer_values && m_timer_values_captured &&
        IsObjectValid(timer_instance))
    {
        SetFloatProperty(timer_instance, STR("playerTimer"), m_original_player_timer);
        SetFloatProperty(timer_instance, STR("timerElapsedTimeSinceLastFrame"),
                         m_original_timer_elapsed);
    }
    m_timer_game_instance.Reset();
    m_timer_values_captured = false;

    if (m_stopwatch_visibility_captured)
        SetWidgetVisibility(m_stopwatch_text.Get(), m_stopwatch_original_visibility);
    m_stopwatch_widget.Reset();
    m_stopwatch_text.Reset();
    m_stopwatch_visibility_captured = false;
    m_timer_disabled = false;
}

auto EntityManager::apply_server_rules(NetworkManager& net_mgr,
                                       RC::Unreal::UObject* current_world) -> void
{
    const bool disable_deleter = !net_mgr.is_deleter_enabled();
    const bool disable_timer = !net_mgr.is_timer_enabled();
    if (net_mgr.is_car_bumps_enabled())
    {
        m_practice_run_tainted = true;
        ensure_integrity_hooks();
    }
    const auto now = Clock::now();
    const bool can_discover_rules =
        m_last_rule_discovery_time == Clock::time_point{} ||
        now - m_last_rule_discovery_time >= DiscoveryInterval;

    if (disable_deleter)
    {
        auto deleter = m_deleter_controller.Get();
        if ((!IsObjectValid(deleter) || deleter->GetWorld() != current_world) &&
            can_discover_rules)
        {
            deleter = RC::Unreal::UObjectGlobals::FindFirstOf(
                STR("deleterController_C"));
            if (!IsObjectValid(deleter) ||
                deleter->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) ||
                deleter->GetWorld() != current_world)
            {
                deleter = nullptr;
            }
            m_deleter_controller = deleter;
            m_deleter_mode_captured = false;
            m_last_rule_discovery_time = now;
        }
        if (IsObjectValid(deleter) && !m_deleter_mode_captured)
        {
            m_deleter_mode_captured = GetBoolProperty(deleter, STR("ambienceMode"),
                                                     m_deleter_original_ambience);
            if (m_deleter_mode_captured)
                if (auto disable = deleter->GetFunctionByNameInChain(STR("disableDeleterForAmbienceMode")))
                {
                    deleter->ProcessEvent(disable, nullptr);
                    RC::Output::send<RC::LogLevel::Normal>(STR("[RunwayMP-Entity] Deleter disabled using native ambience mode.\n"));
                }
        }
        // Native reset can clear ambienceMode on the existing controller.
        bool ambience = false;
        if (m_deleter_mode_captured && GetBoolProperty(deleter, STR("ambienceMode"), ambience) && !ambience)
            if (auto disable = deleter->GetFunctionByNameInChain(STR("disableDeleterForAmbienceMode")))
                deleter->ProcessEvent(disable, nullptr);
        m_deleter_disabled = m_deleter_mode_captured;
        m_deleter_enable_pending = false;
        m_practice_run_tainted = true;
        ensure_integrity_hooks();
    }
    else if (m_deleter_mode_captured)
    {
        if (!m_deleter_enable_pending)
            RC::Output::send<RC::LogLevel::Normal>(STR("[RunwayMP-Entity] Deleter enable queued for native restart.\n"));
        m_deleter_enable_pending = true;
    }
    else
        m_deleter_disabled = false;

    auto instance = m_game_instance.Get();
    if (disable_timer && IsObjectValid(instance))
    {
        if (!m_timer_values_captured || m_timer_game_instance.Get() != instance)
        {
            auto previous_instance = m_timer_game_instance.Get();
            if (m_timer_values_captured && IsObjectValid(previous_instance))
            {
                SetFloatProperty(previous_instance, STR("playerTimer"), m_original_player_timer);
                SetFloatProperty(previous_instance,
                                 STR("timerElapsedTimeSinceLastFrame"),
                                 m_original_timer_elapsed);
            }
            m_timer_game_instance.Reset();
            m_timer_values_captured = false;
            if (m_stopwatch_visibility_captured)
                SetWidgetVisibility(m_stopwatch_text.Get(), m_stopwatch_original_visibility);
            m_stopwatch_widget.Reset();
            m_stopwatch_text.Reset();
            m_stopwatch_visibility_captured = false;
            if (GetFloatProperty(instance, STR("playerTimer"), m_original_player_timer) &&
                GetFloatProperty(instance, STR("timerElapsedTimeSinceLastFrame"),
                                 m_original_timer_elapsed))
            {
                m_timer_game_instance = instance;
                m_timer_values_captured = true;
            }
        }
        SetFloatProperty(instance, STR("playerTimer"), 0.0f);
        SetFloatProperty(instance, STR("timerElapsedTimeSinceLastFrame"), 0.0f);
        m_timer_disabled = true;
        m_practice_run_tainted = true;
        ensure_integrity_hooks();

        auto widget = m_stopwatch_widget.Get();
        if (!IsObjectValid(widget) && can_discover_rules)
        {
            widget = RC::Unreal::UObjectGlobals::FindFirstOf(STR("playerWidget_C"));
            if (!IsObjectValid(widget) ||
                widget->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject))
                widget = nullptr;
            m_stopwatch_widget = widget;
            m_last_rule_discovery_time = now;
        }
        if (IsObjectValid(widget))
        {
            auto text = GetObjectProperty(widget, STR("stopWatchTimeDisplayText"));
            if (!m_stopwatch_visibility_captured &&
                GetWidgetVisibility(text, m_stopwatch_original_visibility))
            {
                m_stopwatch_text = text;
                m_stopwatch_visibility_captured = true;
            }
            SetStopwatchDisplay(widget, false);
        }
    }
    else if (m_timer_values_captured || m_stopwatch_visibility_captured ||
             m_timer_disabled)
    {
        auto timer_instance = m_timer_game_instance.Get();
        if (m_timer_values_captured && IsObjectValid(timer_instance))
        {
            SetFloatProperty(timer_instance, STR("playerTimer"), m_original_player_timer);
            SetFloatProperty(timer_instance, STR("timerElapsedTimeSinceLastFrame"),
                             m_original_timer_elapsed);
        }
        m_timer_game_instance.Reset();
        m_timer_values_captured = false;
        if (m_stopwatch_visibility_captured)
            SetWidgetVisibility(m_stopwatch_text.Get(), m_stopwatch_original_visibility);
        m_stopwatch_widget.Reset();
        m_stopwatch_text.Reset();
        m_stopwatch_visibility_captured = false;
        m_timer_disabled = false;
    }
}

auto EntityManager::clear_remote_actors(uint32_t player_id) -> void
{
    clear_remote_hud_marker(player_id);
    auto actor = m_remote_players.find(player_id);
    if (actor != m_remote_players.end())
    {
        auto object = actor->second.Get();
        if (IsObjectValid(object))
            static_cast<RC::Unreal::AActor*>(object)->K2_DestroyActor();
        m_remote_players.erase(actor);
    }
}

auto EntityManager::remove_remote_player(uint32_t player_id) -> void
{
    clear_remote_actors(player_id);
    m_remote_states.erase(player_id);
}

auto EntityManager::expire_stale_remote_players() -> void
{
    const auto now = Clock::now();
    std::vector<uint32_t> expired;
    for (const auto& [player_id, state] : m_remote_states)
    {
        if (state.last_received != Clock::time_point{} &&
            now - state.last_received >= RemoteStateTimeout)
        {
            expired.push_back(player_id);
        }
    }
    for (const auto player_id : expired)
    {
        RC::Output::send<RC::LogLevel::Error>(
            STR("[RunwayMP-Entity] Remote player {} timed out.\n"), player_id);
        remove_remote_player(player_id);
    }
}

static void DisableRemoteContactSafely(const RC::Unreal::FWeakObjectPtr& actor)
{
    __try {
        auto object = actor.Get();
        if (IsObjectValid(object))
            static_cast<RC::Unreal::AActor*>(object)->SetActorEnableCollision(false);
    } __except (EXCEPTION_EXECUTE_HANDLER) {}
}

auto EntityManager::disable_remote_contacts() -> void
{
    // Include partially enabled actors even if a fault prevented publishing
    // collision_enabled. One invalid weak object must not skip the others.
    for (const auto& [id, actor] : m_remote_players) DisableRemoteContactSafely(actor);
    for (auto& [id, state] : m_remote_states)
    {
        state.collision_enabled = false;
        state.contact.reset();
        state.wheel_contact.reset();
    }
}

auto EntityManager::clear_remote_players() -> void
{
    disable_remote_contacts();
    m_local_collision.restore_local();
    m_shared_level_seconds = -1.0;
    m_reported_level_motion = 0;
    m_bump_needs_rearm = true;
    m_bump_allowance = 300.0f;
    for (const auto &[player_id, actor] : m_remote_players)
    {
        (void)player_id;
        auto object = actor.Get();
        if (IsObjectValid(object))
            static_cast<RC::Unreal::AActor*>(object)->K2_DestroyActor();
    }
    m_remote_players.clear();
    m_remote_states.clear();
    clear_remote_hud_markers();
}

auto EntityManager::clear_remote_hud_marker(uint32_t player_id) -> void
{
    const auto marker = m_remote_hud_markers.find(player_id);
    if (marker == m_remote_hud_markers.end())
        return;
    RemoveWidgetFromParent(marker->second.icon.Get());
    RemoveWidgetFromParent(marker->second.name.Get());
    m_remote_hud_markers.erase(marker);
}

auto EntityManager::clear_remote_hud_markers() -> void
{
    for (const auto& [player_id, marker] : m_remote_hud_markers)
    {
        (void)player_id;
        RemoveWidgetFromParent(marker.icon.Get());
        RemoveWidgetFromParent(marker.name.Get());
    }
    m_remote_hud_markers.clear();
    m_player_marker_canvas.Reset();
    m_player_hud_widget.Reset();
}

auto EntityManager::discover_player_hud() -> RC::Unreal::UObject*
{
    auto hud = m_player_hud_widget.Get();
    const auto now = Clock::now();
    if (m_last_hud_discovery_time != Clock::time_point{} &&
        now - m_last_hud_discovery_time < DiscoveryInterval)
    {
        return IsObjectValid(hud) && hud->GetWorld() == m_current_world.Get() &&
               !hud->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) ? hud
                                                                    : nullptr;
    }
    m_last_hud_discovery_time = now;

    auto discovered = RC::Unreal::UObjectGlobals::FindFirstOf(STR("playerWidget_C"));
    if (!IsObjectValid(discovered) ||
        discovered->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) ||
        discovered->GetWorld() != m_current_world.Get())
    {
        return nullptr;
    }

    // A level HUD is replaced as a unit.  Remove only the widgets this
    // manager created before switching to the new native canvas.
    if (m_player_hud_widget.Get() != discovered)
    {
        clear_remote_hud_markers();
        m_player_hud_widget = discovered;
    }
    return discovered;
}

auto EntityManager::local_hud_progress(RC::Unreal::UObject* current_world) -> float
{
    auto hud = discover_player_hud();
    if (!IsObjectValid(hud))
        return -1.0f;
    auto player_position = GetObjectProperty(hud, STR("playerPos"));
    auto slot = GetObjectProperty(player_position, STR("Slot"));
    UMGVector2D position{};
    UMGVector2D viewport{};
    float viewport_scale = 0.0f;
    if (!GetCanvasSlotPosition(slot, position) ||
        !GetViewportMetrics(current_world, viewport, viewport_scale))
    {
        return -1.0f;
    }
    const float logical_width = viewport.X / viewport_scale;
    if (!std::isfinite(logical_width) || logical_width <= 0.0f)
        return -1.0f;
    return std::clamp(position.X / logical_width, 0.0f, 1.0f);
}

auto EntityManager::update_remote_hud(NetworkManager& net_mgr) -> void
{
    auto hud = discover_player_hud();
    if (!IsObjectValid(hud))
        return;

    auto canvas = m_player_marker_canvas.Get();
    if (!IsObjectValid(canvas))
    {
        auto player_position = GetObjectProperty(hud, STR("playerPos"));
        auto local_slot = GetObjectProperty(player_position, STR("Slot"));
        canvas = GetObjectProperty(local_slot, STR("Parent"));
        if (!IsObjectValid(canvas) ||
            !canvas->GetFunctionByNameInChain(STR("AddChildToCanvas")))
        {
            return;
        }
        m_player_marker_canvas = canvas;
    }

    UMGVector2D viewport{};
    float viewport_scale = 0.0f;
    if (!GetViewportMetrics(m_current_world.Get(), viewport, viewport_scale))
        return;
    const float logical_width = viewport.X / viewport_scale;
    if (!std::isfinite(logical_width) || logical_width <= 0.0f)
        return;

    // playerPos is the native progress marker.  Read its live slot rather
    // than duplicating the exported offsets: the HUD owns its baseline and
    // can change it for a different display/UI scale.
    auto player_position = GetObjectProperty(hud, STR("playerPos"));
    auto local_slot = GetObjectProperty(player_position, STR("Slot"));
    UMGVector2D local_marker_position{};
    UMGVector2D local_marker_size{};
    UMGVector2D local_marker_alignment{};
    UMGAnchors local_marker_anchors{};
    if (!GetCanvasSlotPosition(local_slot, local_marker_position) ||
        !GetCanvasSlotSize(local_slot, local_marker_size) ||
        !GetCanvasSlotAnchors(local_slot, local_marker_anchors) ||
        !GetCanvasSlotAlignment(local_slot, local_marker_alignment))
    {
        return;
    }

    auto icon_template = GetObjectProperty(hud, STR("playerPosProgressIcon"));
    auto text_template = GetObjectProperty(hud, STR("dangerText"));
    if (!IsObjectValid(icon_template) || !IsObjectValid(text_template))
        return;

    for (const auto& [player_id, state] : m_remote_states)
    {
        const float progress = state.motion.sample(MotionTime(Clock::now())).progress;
        if (!std::isfinite(progress) || progress < 0.0f || progress > 1.0f)
        {
            clear_remote_hud_marker(player_id);
            continue;
        }

        // The driving loop refreshes this at most twice per second along with
        // the overhead label.  The HUD must not perform an additional server
        // name lookup every frame.
        const std::string remote_name = state.display_name.empty()
            ? "Player" : state.display_name;

        const auto existing = m_remote_hud_markers.find(player_id);
        auto icon = existing == m_remote_hud_markers.end()
            ? nullptr : existing->second.icon.Get();
        auto name = existing == m_remote_hud_markers.end()
            ? nullptr : existing->second.name.Get();
        if (!IsObjectValid(icon) || !IsObjectValid(name))
        {
            clear_remote_hud_marker(player_id);
            // Copy the local UImage's brush from the known native template.
            // Its outer is the HUD so CanvasPanel owns it until we remove it.
            icon = RC::Unreal::UObjectGlobals::NewObject<RC::Unreal::UObject>(
                hud, icon_template->GetClassPrivate());
            // Construct a clean TextBlock from the game's own class; copying
            // dangerText would retain its Blueprint text binding.
            name = RC::Unreal::UObjectGlobals::NewObject<RC::Unreal::UObject>(
                hud, text_template->GetClassPrivate());
            if (!IsObjectValid(icon) || !IsObjectValid(name))
                continue;
            PrepareMarkerStyle(icon, icon_template, name);
            auto icon_slot = AddChildToCanvas(canvas, icon);
            auto name_slot = AddChildToCanvas(canvas, name);
            if (!IsObjectValid(icon) || !IsObjectValid(name) ||
                !IsObjectValid(icon_slot) || !IsObjectValid(name_slot))
            {
                RemoveWidgetFromParent(icon);
                RemoveWidgetFromParent(name);
                m_remote_hud_markers.erase(player_id);
                continue;
            }
            m_remote_hud_markers[player_id] = {icon, name};
            // Match playerPos exactly.  The icon is a direct UImage rather
            // than the game's ScaleBox wrapper, so its canvas slot must own
            // the native marker's complete geometry.
            SetCanvasSlotAnchors(icon_slot, local_marker_anchors);
            SetCanvasSlotAlignment(icon_slot, local_marker_alignment);
            SetCanvasSlotZOrder(icon_slot, 11);
            SetCanvasSlotSize(icon_slot, local_marker_size);
            SetCanvasSlotAnchors(name_slot, local_marker_anchors);
            SetCanvasSlotAlignment(name_slot, {0.5f, 1.0f});
            SetCanvasSlotZOrder(name_slot, 12);
            SetCanvasSlotSize(name_slot, {260.0f, 24.0f});
        }

        const int name_lane = static_cast<int>(player_id % 3u);
        const float x = std::clamp(progress, 0.0f, 1.0f) * logical_width;
        auto icon_slot = GetObjectProperty(icon, STR("Slot"));
        auto name_slot = GetObjectProperty(name, STR("Slot"));
        // Keep every remote icon on the native track baseline.  The previous
        // player-id lane offsets were applied vertically, which made some
        // markers float above the meter instead of identifying their actual
        // position.  Names may use separate rows without moving their icon.
        SetCanvasSlotPosition(icon_slot, {x, local_marker_position.Y});
        SetCanvasSlotPosition(name_slot, {
            std::clamp(x, std::min(130.0f, logical_width * 0.5f),
                       std::max(logical_width - 130.0f, logical_width * 0.5f)),
            local_marker_position.Y - local_marker_size.Y * 0.5f - 4.0f -
                name_lane * 24.0f});
        const std::string player_name = remote_name + " #" + std::to_string(player_id);
        auto& marker = m_remote_hud_markers.at(player_id);
        if (marker.displayed_name != player_name)
        {
            SetTextBlockText(name, Utf8ToEngineString(player_name));
            marker.displayed_name = player_name;
        }
    }
}

auto EntityManager::update(NetworkManager &net_mgr) -> void
{
    static thread_local bool b_in_update = false;
    if (b_in_update) return;
    b_in_update = true;
    struct UpdateScope {
        bool& value;
        ~UpdateScope() { value = false; }
    } update_scope{b_in_update};
    struct ContactUpdateGuard {
        EntityManager& manager;
        bool complete{};
        ~ContactUpdateGuard() {
            if (!complete) {
                manager.disable_remote_contacts();
                manager.m_local_collision.restore_local();
            }
        }
    } contact_guard{*this};
    m_active_network = &net_mgr;
    m_game_thread_id = GetCurrentThreadId();
    m_shared_level_seconds = -1.0;
    // A frame can drain many queued packets after a stall. Timestamp the batch
    // once so its newest pose replaces the backlog instead of replaying it.
    const auto received_at = Clock::now();
    net_mgr.update(
        [this, received_at](const PlayerPacket &packet) {
            if (!m_sync_active || packet.map_epoch != m_current_map_epoch ||
                !std::isfinite(packet.pos_x) || !std::isfinite(packet.pos_y) ||
                !std::isfinite(packet.pos_z) || !std::isfinite(packet.pitch) ||
                !std::isfinite(packet.yaw) || !std::isfinite(packet.roll))
            {
                return;
            }

            auto &state = m_remote_states[packet.player_id];
            if (!state.has_sequence)
            {
                RC::Output::send<RC::LogLevel::Error>(
                    STR("[RunwayMP-Entity] Received first transform for player {}.\n"),
                    packet.player_id);
            }
            if (!state.has_sequence ||
                static_cast<int32_t>(packet.sequence - state.packet.sequence) > 0)
            {
                state.packet = packet;
                state.last_received = received_at;
                state.motion.push(packet, MotionTime(state.last_received));
                state.has_sequence = true;
            }
        },
        [this](uint32_t player_id) {
            remove_remote_player(player_id);
        });
    // Drain on every tick, including loading/pause paths. Old impacts must not
    // accumulate and fire when the player returns to a live car.
    const auto incoming_bumps = net_mgr.take_car_bumps();
    RunwayProtocol::PlayerPacket correction{};
    bool has_correction = net_mgr.take_local_correction(correction);
    if (m_discard_local_correction) has_correction = false;
    m_discard_local_correction = false;

    if (!net_mgr.is_connected())
    {
        if (m_was_connected)
        {
            if (m_managed_input_held)
                set_local_input(m_managed_input_car.Get(), m_managed_input_controller.Get(), true);
            restore_server_rules();
            clear_remote_players();
        }
        m_was_connected = false;
        m_was_host = false;
        m_host_map_choice_allowed = false;
        m_gameplay_ready = false;
        m_sync_active = false;
        m_current_map_epoch = 0;
        m_authorized_round = m_authorized_spawn_generation = 0;
        m_reset_round = m_reset_spawn_generation = 0;
        m_native_start_anchor_verified = false;
        net_mgr.set_native_start_anchor_verified(false);
        net_mgr.set_native_finish_hook_supported(false);
        m_managed_input_held = false;
        m_managed_input_car.Reset();
        m_managed_input_controller.Reset();
        m_managed_travel_target.clear();
        m_native_load_timed_out = false;
        m_native_load_deadline = {};
        m_reported_native_anchor.clear();
        m_native_load_in_progress = false;
        m_has_pending_managed_spawn = false;
        m_next_managed_travel_attempt = {};
        m_last_announced_map.clear();
        update_status(STR("Disconnected"));
        return;
    }
    m_was_connected = true;
    const auto& selected_map = net_mgr.approved_map();
    if (!net_mgr.is_managed_match() || !selected_map.content_verified ||
        m_managed_travel_target != selected_map.native_id + ":" + selected_map.content_hash ||
        m_native_load_epoch != net_mgr.get_session_epoch()) {
        m_native_load_in_progress = false;
        m_native_load_timed_out = false;
        m_native_load_deadline = {};
    } else if (m_native_load_deadline != Clock::time_point{} && Clock::now() >= m_native_load_deadline) {
        m_native_load_in_progress = false;
        m_native_load_timed_out = true;
    }
    if (m_native_load_timed_out) {
        m_sync_active = m_gameplay_ready = false;
        net_mgr.set_native_start_anchor_verified(false);
        update_status(STR("Native map loading timed out. Leave the room and return to the main menu before retrying."));
        return;
    }
    const bool became_host = net_mgr.is_host() && !m_was_host;
    if (became_host)
    {
        // Inherit the server's track without replacing it with whatever the
        // successor happened to be viewing when the old host disconnected.
        m_last_announced_map.clear();
        m_host_map_choice_allowed = net_mgr.get_session_map().empty();
    }
    m_was_host = net_mgr.is_host();
    // Keep this ahead of gameplay discovery: peers can switch maps while the
    // local game is still loading, and their last transform must not linger.
    expire_stale_remote_players();

    const auto discovery_now = Clock::now();
    auto pc = m_player_controller.Get();
    if (!IsObjectValid(pc))
    {
        if (m_last_discovery_time != Clock::time_point{} &&
            discovery_now - m_last_discovery_time < DiscoveryInterval)
        {
            update_status(STR("Waiting for player controller"));
            return;
        }
        m_last_discovery_time = discovery_now;
        pc = RC::Unreal::UObjectGlobals::FindFirstOf(STR("PC_MainMenu_C"));
        if (!pc || pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) ||
            !IsObjectValid(pc))
        {
            pc = RC::Unreal::UObjectGlobals::FindFirstOf(
                STR("PlayerController"));
        }
        if (!pc || pc->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject) ||
            !IsObjectValid(pc))
        {
            update_status(STR("Waiting for player controller"));
            return;
        }
        m_player_controller = pc;
    }

    auto actor_pc = static_cast<RC::Unreal::AActor *>(pc);
    auto current_world = actor_pc->GetWorld();
    if (!current_world)
    {
        update_status(STR("Waiting for world"));
        return;
    }
    if (m_current_world.Get() && current_world != m_current_world.Get())
    {
        has_correction = false;
        // A streaming transition can expose the new world before the level-id
        // struct updates.  Release the old world state before touching either.
        restore_server_rules(false);
        clear_remote_players();
        m_current_world = current_world;
        m_practice_run_tainted = false;
    }

    // currentlLevelID remains populated in the menu, so the game mode must
    // decide authority before any level-change code can announce that value.
    auto early_game_mode = m_game_mode.Get();
    if (!IsObjectValid(early_game_mode) ||
        early_game_mode->GetWorld() != current_world)
    {
        m_game_mode = GetCurrentGameMode(current_world);
        early_game_mode = m_game_mode.Get();
    }
    if (IsObjectValid(early_game_mode) &&
        early_game_mode->GetClassPrivate()->GetName() == STR("GM_MainMenu_C"))
    {
        // Keep the persistent menu ID only as a local cache.  It must never
        // become a new server map announcement.
        m_active_level_name = GetCurrentLevelName(m_game_instance);
        if (!net_mgr.is_managed_match() && net_mgr.is_host() && !m_last_announced_map.empty())
        {
            net_mgr.select_map({});
        }
        m_last_announced_map.clear();
        m_host_map_choice_allowed = !net_mgr.is_managed_match() && net_mgr.is_host();
        restore_server_rules(false);
        clear_remote_players();
        m_gameplay_ready = false;
        m_sync_active = false;
        m_current_map_epoch = 0;
        m_native_start_anchor_verified = false;
        m_ghost_car_class.Reset();
        m_ghost_class_resolve_attempted = false;
        if (net_mgr.is_managed_match() && request_managed_travel(net_mgr, current_world))
            update_status(STR("Loading server-selected level"));
        else
            update_status(STR("Waiting for level"));
        return;
    }

    if (!IsObjectValid(m_game_instance.Get()))
    {
        if (m_last_discovery_time != Clock::time_point{} &&
            discovery_now - m_last_discovery_time < DiscoveryInterval)
        {
            update_status(STR("Waiting for level"));
            return;
        }
        m_last_discovery_time = discovery_now;
    }
    const auto level_name = GetCurrentLevelName(m_game_instance);
    if (level_name.empty())
    {
        if (!net_mgr.is_managed_match() && net_mgr.is_host() && !m_last_announced_map.empty())
        {
            net_mgr.select_map({});
            m_last_announced_map.clear();
        }
        restore_server_rules(false);
        clear_remote_players();
        m_active_level_name.clear();
        m_practice_run_tainted = false;
        m_gameplay_ready = false;
        m_game_mode.Reset();
        m_current_world = current_world;
        m_current_map_epoch = 0;
        m_native_start_anchor_verified = false;
        m_sync_active = false;
        m_ghost_car_class.Reset();
        m_ghost_class_resolve_attempted = false;
        update_status(STR("Waiting for level"));
        return;
    }
    if (level_name != m_active_level_name)
    {
        if (!net_mgr.is_managed_match() && net_mgr.is_host() && !became_host)
            m_host_map_choice_allowed = true;
        restore_server_rules(false);
        clear_remote_players();
        m_active_level_name = level_name;
        m_practice_run_tainted = false;
        // Announce only after validating the gameplay mode below. The game
        // instance retains the previous level ID in its main menu.
        m_gameplay_ready = false;
        m_game_mode.Reset();
        m_current_world = current_world;
        m_current_map_epoch = 0;
        m_native_start_anchor_verified = false;
        m_sync_active = false;
        m_ghost_car_class.Reset();
        m_ghost_class_resolve_attempted = false;
        update_status(STR("Loading level"));
        return;
    }

    auto game_mode = m_game_mode.Get();
    if (!IsObjectValid(game_mode) || game_mode->GetWorld() != current_world)
        m_game_mode = GetCurrentGameMode(current_world);
    game_mode = m_game_mode.Get();
    const auto game_mode_class_name =
        IsObjectValid(game_mode) ? game_mode->GetClassPrivate()->GetName()
                                 : RC::StringType{};
    if (!IsObjectValid(game_mode) ||
        game_mode_class_name != STR("GameModeSinglePlayer_C"))
    {
        restore_server_rules(false);
        m_gameplay_ready = false;
        m_sync_active = false;
        update_status(STR("Waiting for gameplay"));
        return;
    }
    const std::string local_level_id{level_name.begin(), level_name.end()};
    if (!net_mgr.is_managed_match() && net_mgr.is_host() && local_level_id != m_last_announced_map &&
        (m_host_map_choice_allowed || net_mgr.get_session_map().empty() ||
         local_level_id == net_mgr.get_session_map()))
    {
        net_mgr.select_map(local_level_id);
        m_last_announced_map = local_level_id;
        m_host_map_choice_allowed = false;
    }

    const auto& session_map = net_mgr.get_session_map();
    const uint32_t session_epoch = net_mgr.get_session_epoch();
    if (session_epoch != m_current_map_epoch)
    {
        restore_server_rules();
        clear_remote_players();
        m_current_map_epoch = session_epoch;
        m_authorized_round = m_authorized_spawn_generation = 0;
        m_reset_round = m_reset_spawn_generation = 0;
        m_native_start_anchor_verified = false;
        net_mgr.set_native_start_anchor_verified(false);
        net_mgr.set_native_finish_hook_supported(false);
        m_sync_active = false;
        m_ghost_car_class.Reset();
        m_ghost_class_resolve_attempted = false;
        m_last_send_time = {};
        RC::Output::send<RC::LogLevel::Error>(
            STR("[RunwayMP-Entity] Server map epoch changed.\n"));
    }
    if (!net_mgr.has_session() || session_map.empty())
    {
        restore_server_rules();
        clear_remote_players();
        m_sync_active = false;
        m_gameplay_ready = false;
        update_status(STR("Server has no active map"));
        return;
    }
    const auto& approved_map = net_mgr.approved_map();
    const bool managed_map_matches = approved_map.content_verified &&
        local_level_id == approved_map.native_id && session_map == approved_map.id &&
        m_managed_travel_target == approved_map.native_id + ":" + approved_map.content_hash;
    if (net_mgr.is_managed_match() ? !managed_map_matches : session_map != local_level_id)
    {
        restore_server_rules();
        clear_remote_players();
        m_sync_active = false;
        m_gameplay_ready = false;
        if (net_mgr.is_managed_match() && request_managed_travel(net_mgr, current_world))
        {
            update_status(STR("Loading server-selected level"));
            return;
        }
        RC::StringType status = STR("Server requires ");
        status += ToEngineString(session_map);
        status += net_mgr.is_managed_match() ? STR("; waiting for verified native travel") : STR("; select it in native menu");
        update_status(status);
        return;
    }
    bool native_loading{};
    if (net_mgr.is_managed_match() &&
        (!GetBoolProperty(m_game_instance.Get(), STR("isLoadingLevel"), native_loading) || native_loading)) {
        update_status(STR("Waiting for native level loading"));
        return;
    }
    if (current_world != m_current_world.Get())
    {
        has_correction = false;
        restore_server_rules(false);
        clear_remote_players();
        m_current_world = current_world;
        m_practice_run_tainted = false;
        m_ghost_car_class.Reset();
        m_ghost_class_resolve_attempted = false;
        m_last_send_time = {};
    }
    m_sync_active = true;
    m_shared_level_seconds = net_mgr.level_time_seconds();
    m_shared_level_sample = Clock::now();
    if (net_mgr.is_managed_match() || m_shared_level_seconds >= 0) ensure_integrity_hooks();
    if (net_mgr.is_managed_match())
        net_mgr.set_native_finish_hook_supported(
            m_process_internal_hook_id != RC::Unreal::Hook::ERROR_ID &&
            m_process_local_script_hook_id != RC::Unreal::Hook::ERROR_ID);
    apply_server_rules(net_mgr, current_world);

    RC::Unreal::UObject *local_car_obj = GetObjectProperty(pc, STR("carRef"));
    if (!IsObjectValid(local_car_obj))
    {
        auto get_pawn = pc->GetFunctionByNameInChain(STR("K2_GetPawn"));
        if (get_pawn)
        {
            struct
            {
                RC::Unreal::UObject *ReturnValue{nullptr};
            } params{};
            pc->ProcessEvent(get_pawn, &params);
            local_car_obj = params.ReturnValue;
        }
    }

    if (!IsObjectValid(local_car_obj) ||
        local_car_obj->HasAnyFlags(RC::Unreal::RF_ClassDefaultObject))
    {
        update_status(STR("Waiting for local car"));
        return;
    }
    if (!m_gameplay_ready)
    {
        m_native_load_in_progress = false;
        m_gameplay_ready = true;
        m_native_load_deadline = {};
        RC::Output::send<RC::LogLevel::Error>(
            STR("[RunwayMP-Entity] Gameplay synchronization is ready.\n"));
    }
    const auto now = Clock::now();

    if (net_mgr.is_managed_match()) {
        // The menu may record ready intent with the master, but ENet readiness
        // is withheld until this exact map has verified content and a trusted
        // native start anchor. No map name alone authorizes a match start.
        verify_native_start_anchor(net_mgr, current_world);
        net_mgr.report_native_ready();
        // Native finish submission is never a multiplayer result authority.
        m_practice_run_tainted = true;
        apply_managed_spawn(net_mgr, current_world, local_car_obj, pc);
        const bool may_drive = net_mgr.start_allowed() &&
            m_authorized_round == net_mgr.round_id() &&
            m_authorized_spawn_generation == net_mgr.spawn_generation();
        if (may_drive == m_managed_input_held || (!may_drive && m_managed_input_car.Get() != local_car_obj)) {
            set_local_input(local_car_obj, pc, may_drive);
            m_managed_input_held = !may_drive;
        }
    }

    const WorldOrigin local_origin = GetWorldOrigin(current_world);
    auto car_actor = static_cast<RC::Unreal::AActor *>(local_car_obj);
    if (has_correction &&
        correction.map_epoch == m_current_map_epoch)
    {
        // Teleporting the local chassis invalidates existing remote contacts.
        disable_remote_contacts();
        m_local_collision.restore_local();
        m_bump_needs_rearm = true;
        m_bump_allowance = 300.0f;
        RC::Unreal::FVector correction_location{
            static_cast<double>(correction.origin_x) + correction.pos_x - local_origin.X,
            static_cast<double>(correction.origin_y) + correction.pos_y - local_origin.Y,
            static_cast<double>(correction.origin_z) + correction.pos_z - local_origin.Z};
        RC::Unreal::FRotator correction_rotation{
            correction.pitch, correction.yaw, correction.roll};
        RC::Unreal::FHitResult hit{};
        if (car_actor->K2_SetActorLocationAndRotation(
                correction_location, correction_rotation, false, hit, true))
            RC::Output::send(STR("[RunwayMP] Server rejected movement; corrected local car to the last accepted pose.\n"));
    }
    const float visual_delta = m_last_visual_update == Clock::time_point{} ? 0.016f :
        std::clamp(std::chrono::duration<float>(now - m_last_visual_update).count(), 0.0f, 0.1f);
    m_last_visual_update = now;
    const bool bump_active = net_mgr.is_car_bumps_enabled() &&
        !IsLocallyPaused(current_world) && VehicleVisuals::can_bump(local_car_obj);
    if (!bump_active)
        m_bump_needs_rearm = true;
    if (m_bump_needs_rearm)
    {
        m_bump_ready_after = now + std::chrono::milliseconds(750);
        if (bump_active) m_bump_needs_rearm = false;
    }
    const bool bump_ready = bump_active && now >= m_bump_ready_after;
    const bool native_contact_ready = bump_ready;
    if (!bump_ready) m_local_collision.restore_local();
    m_bump_allowance = std::min(300.0f, m_bump_allowance + 1200.0f * visual_delta);
    if (bump_ready)
    {
        std::array<float, 3> delta_velocity{};
        for (const auto& bump : incoming_bumps)
        {
            if (bump.map_epoch != m_current_map_epoch) continue;
            for (size_t axis = 0; axis < 3; ++axis)
                delta_velocity[axis] += bump.delta_velocity[axis];
        }
        const float magnitude = std::sqrt(delta_velocity[0] * delta_velocity[0] +
            delta_velocity[1] * delta_velocity[1] + delta_velocity[2] * delta_velocity[2]);
        if (std::isfinite(magnitude) && magnitude > 0.001f && m_bump_allowance > 0.0f)
        {
            const float amount = std::min(magnitude, m_bump_allowance);
            for (auto& value : delta_velocity) value *= amount / magnitude;
            if (VehicleVisuals::apply_bump(local_car_obj, delta_velocity))
            {
                m_bump_allowance -= amount;
                if (now - m_last_bump_log >= std::chrono::seconds(1))
                {
                    m_last_bump_log = now;
                    RC::Output::send(STR("[RunwayMP-Physics] Applied server car bump: {} cm/s.\n"), amount);
                }
            }
        }
    }
    if (m_last_appearance_capture == Clock::time_point{} || now - m_last_appearance_capture >= std::chrono::seconds(1))
    {
        m_last_appearance_capture = now;
        auto manager = RC::Unreal::UObjectGlobals::FindFirstOf(STR("ghostManager_C"));
        if (!IsObjectValid(manager) || manager->GetWorld() != current_world) manager = nullptr;
        m_ghost_manager = manager;
        const auto appearance = VehicleVisuals::capture_appearance(manager);
        if (!appearance.empty()) net_mgr.set_appearance(appearance);
    }
    auto contact_location = car_actor->K2_GetActorLocation();
    const std::array<double, 3> contact_position{
        contact_location.GetX() + local_origin.X, contact_location.GetY() + local_origin.Y,
        contact_location.GetZ() + local_origin.Z};
    if ((!net_mgr.is_managed_match() || (net_mgr.start_allowed() &&
         m_authorized_round == net_mgr.round_id() &&
         m_authorized_spawn_generation == net_mgr.spawn_generation())) &&
        (m_last_send_time == Clock::time_point{} ||
        now - m_last_send_time >= SendInterval))
    {
        auto location = car_actor->K2_GetActorLocation();
        auto rotation = car_actor->K2_GetActorRotation();
        const float progress = local_hud_progress(current_world);
        auto animation = VehicleVisuals::capture_animation(local_car_obj);
        if (!bump_ready) animation.flags &= ~16u;
        net_mgr.send_local_transform(
            m_current_map_epoch, local_origin.X, local_origin.Y, local_origin.Z,
            static_cast<float>(location.GetX()),
            static_cast<float>(location.GetY()),
            static_cast<float>(location.GetZ()),
            static_cast<float>(rotation.GetPitch()),
            static_cast<float>(rotation.GetYaw()),
            static_cast<float>(rotation.GetRoll()), progress,
            animation);
        m_last_send_time = now;
    }

    auto ghost_car_class = m_ghost_car_class.Get();
    if (!IsObjectValid(ghost_car_class) && !m_ghost_class_resolve_attempted)
    {
        m_ghost_class_resolve_attempted = true;
        ghost_car_class =
            RC::Unreal::UObjectGlobals::StaticFindObject<RC::Unreal::UClass *>(
                nullptr, nullptr, STR("/Game/ghosts/ghostCar.ghostCar_C"));
        if (!IsObjectValid(ghost_car_class))
        {
            try
            {
                RC::Unreal::FSoftObjectPath path(
                    RC::Unreal::FString(STR("/Game/ghosts/ghostCar.ghostCar")));
                auto asset = path.TryLoad();
                auto generated_class =
                    GetObjectProperty(asset, STR("GeneratedClass"));
                if (IsObjectValid(generated_class))
                {
                    ghost_car_class = generated_class;
                }
                else if (IsObjectValid(asset))
                {
                    const auto asset_class_name =
                        asset->GetClassPrivate()->GetName();
                    if (asset_class_name == STR("BlueprintGeneratedClass") ||
                        asset_class_name == STR("Class"))
                    {
                        ghost_car_class = asset;
                    }
                }
            }
            catch (const std::exception&)
            {
                RC::Output::send<RC::LogLevel::Error>(
                    STR("[RunwayMP-Entity] ghostCar load threw an exception.\n"));
            }
        }
        RC::Output::send<RC::LogLevel::Error>(
            IsObjectValid(ghost_car_class)
                ? STR("[RunwayMP-Entity] Resolved ghostCar_C.\n")
                : STR("[RunwayMP-Entity] Could not resolve ghostCar_C.\n"));
        m_ghost_car_class = ghost_car_class;
    }

    const bool refresh_lifetime = now - m_last_lifetime_refresh >= std::chrono::seconds(1);
    if (refresh_lifetime) m_last_lifetime_refresh = now;
    bool spawn_failed = false;
    bool any_physical_contact = false;
    std::array<RunwayMP::WheelContact::Wheel, 4> local_wheels{};
    std::array<std::array<double, 3>, 4> local_contact_velocities{};
    std::array<float, 3> wheel_delta_velocity{};
    bool wheel_snapshot_attempted = false;
    bool wheel_snapshot_valid = false;
    for (auto &[player_id, state] : m_remote_states)
    {
        const auto pose = state.motion.sample(MotionTime(now));
        const double target_x = pose.position[0] - local_origin.X;
        const double target_y = pose.position[1] - local_origin.Y;
        const double target_z = pose.position[2] - local_origin.Z;

        auto actor = m_remote_players.find(player_id);
        auto actor_object = actor == m_remote_players.end() ? nullptr : actor->second.Get();
        if (!IsObjectValid(actor_object))
        {
            if (!IsObjectValid(ghost_car_class))
                continue;
            if (now < state.next_spawn_attempt) { spawn_failed = true; continue; }
            state.next_spawn_attempt = now + std::chrono::seconds(1);

            // A destroyed car can leave its controller alive.  Tear down both
            // before replacing either map entry, while retaining this packet.
            clear_remote_actors(player_id);

            RC::Unreal::FVector spawn_location{target_x, target_y, target_z};
            RC::Unreal::FRotator spawn_rotation{
                pose.rotation[0], pose.rotation[1], pose.rotation[2]};
            RC::Unreal::FTransform spawn_transform{
                spawn_rotation.Quaternion(), spawn_location,
                RC::Unreal::FVector{1.0, 1.0, 1.0}};
            auto spawned =
                RC::Unreal::UGameplayStatics::BeginDeferredActorSpawnFromClass(
                    current_world, static_cast<RC::Unreal::UClass*>(ghost_car_class), spawn_transform,
                    RC::Unreal::ESpawnActorCollisionHandlingMethod::AlwaysSpawn);
            if (!IsObjectValid(spawned))
            {
                spawn_failed = true;
                continue;
            }

            auto finished = FinishRemoteSpawn(spawned, spawn_transform);
            if (!IsObjectValid(finished)) {
                if (IsObjectValid(spawned)) spawned->K2_DestroyActor();
                spawn_failed = true;
                continue;
            }
            spawned = finished;

            // ghostCar_C owns its Mesh and wheel components.  carRef instead
            // points at the local newCar_C and must never be touched here.
            spawned->SetActorHiddenInGame(false);
            spawned->SetActorEnableCollision(false);
            // Hide the baked replay label until our remote-only name updater
            // replaces it with this driver's Steam display name.
            SetSceneComponentVisibility(GetObjectProperty(spawned, STR("Widget")),
                                        false);
            // activateGhost replays carStates and can overwrite packet-driven
            // transforms.  Remote state has no replay data, so keep it idle.
            spawned->SetActorTickEnabled(false);
            // Engine-owned expiry also cleans up after a DLL hot unload or an
            // integration fault, when our game-thread cleanup can no longer run.
            RefreshLifetime(spawned);
            m_remote_players[player_id] = spawned;
            state.collision_configured = false;
            state.collision_enabled = false;
            state.contact.reset();
            state.wheel_contact.reset();
            state.next_collision_attempt = {};
            // Fetch identity and cosmetics immediately for a newly visible
            // remote car, then throttle the read-side lookups below.
            state.display_name = net_mgr.get_player_name(player_id);
            state.next_nameplate_update = now + std::chrono::milliseconds(500);
            SetRemoteGhostDisplayName(spawned, state.display_name);
            state.attempted_appearance.clear();
            state.pending_appearance = net_mgr.get_player_appearance(player_id);
            state.appearance_applied = false;
            state.appearance_attempts = 0;
            state.next_appearance_lookup = now + std::chrono::milliseconds(500);
            state.next_appearance_attempt = {};
            RC::Output::send<RC::LogLevel::Error>(
                STR("[RunwayMP-Entity] Spawned remote ghost actor {}.\n"),
                player_id);
            continue;
        }

        auto remote_actor = static_cast<RC::Unreal::AActor*>(actor_object);
        if (native_contact_ready && !state.collision_configured && now >= state.next_collision_attempt)
        {
            state.next_collision_attempt = now + std::chrono::seconds(1);
            state.collision_configured = VehicleCollision::configure_remote(remote_actor, local_car_obj);
            RC::Output::send(STR("[RunwayMP-Physics] Player {} physical chassis: {}.\n"), player_id,
                state.collision_configured ? STR("configured") : STR("unavailable; contact disabled"));
        }
        const bool contact_enabled = state.contact.update(pose.position, contact_position, MotionTime(now),
            native_contact_ready && state.collision_configured &&
            (state.packet.animation.flags & 17u) == 17u && (pose.animation.flags & 17u) == 17u &&
            now - state.last_received <= std::chrono::milliseconds(200));
        // Disable before moving a snapped proxy. Re-enable only after the
        // discontinuity/spawn guards have observed a stable, separated car.
        if (!contact_enabled && state.collision_enabled)
        {
            VehicleCollision::set_remote_enabled(remote_actor, false);
            state.collision_enabled = false;
        }
        if (state.next_nameplate_update == Clock::time_point{} ||
            now >= state.next_nameplate_update)
        {
            state.display_name = net_mgr.get_player_name(player_id);
            state.next_nameplate_update = now + std::chrono::milliseconds(500);
            SetRemoteGhostDisplayName(remote_actor, state.display_name);
        }
        if (refresh_lifetime) RefreshLifetime(remote_actor);
        RC::Unreal::FVector next_location{target_x, target_y, target_z};
        RC::Unreal::FRotator next_rotation{
            pose.rotation[0], pose.rotation[1], pose.rotation[2]};
        RC::Unreal::FHitResult hit{};
        remote_actor->K2_SetActorLocationAndRotation(
            next_location, next_rotation, false, hit, !state.collision_enabled);
        if (contact_enabled && !state.collision_enabled)
        {
            state.collision_enabled = m_local_collision.enable_local(local_car_obj) &&
                VehicleCollision::set_remote_enabled(remote_actor, true);
            if (state.collision_enabled)
                RC::Output::send(STR("[RunwayMP-Physics] Player {} physical contact enabled.\n"), player_id);
        }
        if (state.next_appearance_lookup == Clock::time_point{} ||
            now >= state.next_appearance_lookup)
        {
            state.pending_appearance = net_mgr.get_player_appearance(player_id);
            state.next_appearance_lookup = now + std::chrono::milliseconds(500);
        }
        const auto& appearance = state.pending_appearance;
        if (!appearance.empty() && (appearance != state.attempted_appearance ||
                (!state.appearance_applied && state.appearance_attempts < 3)) &&
            now >= state.next_appearance_attempt && IsObjectValid(m_ghost_manager.Get()) &&
            m_ghost_manager.Get()->GetWorld() == current_world)
        {
            state.next_appearance_attempt = now + std::chrono::seconds(1);
            if (appearance != state.attempted_appearance) state.appearance_attempts = 0;
            ++state.appearance_attempts;
            state.attempted_appearance = appearance;
            VehicleCollision::set_remote_enabled(remote_actor, false);
            state.collision_enabled = false;
            state.collision_configured = false;
            state.contact.reset();
            state.wheel_contact.reset();
            state.appearance_applied = VehicleVisuals::apply_appearance(remote_actor, m_ghost_manager.Get(), appearance);
            if (state.appearance_applied)
            {
                // initializeCosmetics also paints displayText with the car's
                // color. Restore the name style after every cosmetic update,
                // even when the player's name and widget have not changed.
                SetRemoteGhostDisplayName(remote_actor, state.display_name, true);
            }
            RC::Output::send(STR("[RunwayMP-Entity] Player {} appearance: {}.\n"), player_id,
                state.appearance_applied ? STR("native cosmetics applied") : STR("unavailable; using fallback car"));
        }
        VehicleVisuals::apply_animation(remote_actor, pose.animation, visual_delta);
        // Physical wheel bodies are disabled in newCarPhys. Keep the native
        // suspension intact and transfer bounded visual-wheel contacts into
        // the existing chassis, using the same budget as server bump events.
        const double wheel_dx = pose.position[0] - contact_position[0];
        const double wheel_dy = pose.position[1] - contact_position[1];
        const double wheel_dz = pose.position[2] - contact_position[2];
        if (state.collision_enabled &&
            wheel_dx * wheel_dx + wheel_dy * wheel_dy + wheel_dz * wheel_dz < 2000.0 * 2000.0)
        {
            if (!wheel_snapshot_attempted)
            {
                wheel_snapshot_attempted = true;
                wheel_snapshot_valid = VehicleCollision::capture_wheels(local_car_obj, local_wheels) &&
                    VehicleCollision::wheel_velocities(local_car_obj, local_wheels, local_contact_velocities);
            }
            std::array<RunwayMP::WheelContact::Wheel, 4> remote_wheels{};
            if (wheel_snapshot_valid && VehicleCollision::capture_wheels(remote_actor, remote_wheels))
            {
                const auto response = state.wheel_contact.update_with_velocities(local_wheels, remote_wheels,
                    local_contact_velocities, MotionTime(now), true);
                for (size_t axis = 0; axis < 3; ++axis)
                    wheel_delta_velocity[axis] += response.delta_velocity[axis];
            }
            else
            {
                state.wheel_contact.reset();
                if (now - m_last_wheel_contact_log >= std::chrono::seconds(5))
                {
                    m_last_wheel_contact_log = now;
                    RC::Output::send(STR("[RunwayMP-Physics] Wheel contact snapshot unavailable.\n"));
                }
            }
        }
        else state.wheel_contact.reset();
        any_physical_contact = any_physical_contact || state.collision_enabled;
    }
    const float wheel_magnitude = std::sqrt(wheel_delta_velocity[0] * wheel_delta_velocity[0] +
        wheel_delta_velocity[1] * wheel_delta_velocity[1] + wheel_delta_velocity[2] * wheel_delta_velocity[2]);
    if (std::isfinite(wheel_magnitude) && wheel_magnitude > .001f && m_bump_allowance > 0)
    {
        const float amount = std::min(wheel_magnitude, m_bump_allowance);
        for (auto& value : wheel_delta_velocity) value *= amount / wheel_magnitude;
        if (VehicleVisuals::apply_bump(local_car_obj, wheel_delta_velocity))
        {
            m_bump_allowance -= amount;
            if (now - m_last_wheel_contact_log >= std::chrono::seconds(1))
            {
                m_last_wheel_contact_log = now;
                RC::Output::send(STR("[RunwayMP-Physics] Applied wheel contact: {} cm/s.\n"), amount);
            }
        }
    }
    if (!any_physical_contact) m_local_collision.restore_local();
    contact_guard.complete = true;
    update_remote_hud(net_mgr);
    update_status(spawn_failed ? STR("Remote car spawn failed; retrying") :
                  IsLocallyPaused(current_world) ? STR("Paused locally; other players continue") :
                  IsObjectValid(ghost_car_class) ? STR("Sharing driving state") : STR("Loading remote car"));
}
