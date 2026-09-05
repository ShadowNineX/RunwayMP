#include "LevelStateSync.hpp"
#include "LevelPhase.hpp"
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/AActor.hpp>

namespace
{
using namespace RC::Unreal;
template<class T> T* Property(UStruct* type, const wchar_t* name)
{
    auto property = type ? type->GetPropertyByNameInChain(name) : nullptr;
    return property && property->IsA<T>() ? static_cast<T*>(property) : nullptr;
}

bool Float(UStruct* type, void* data, const wchar_t* name, float& value, bool write = false)
{
    auto property = Property<FFloatProperty>(type, name);
    if (!property || !data) return false;
    auto storage = property->ContainerPtrToValuePtr<void>(data);
    if (write) property->SetPropertyValue(storage, value);
    else value = property->GetPropertyValue(storage);
    return std::isfinite(value);
}

bool MotionSpeed(UObject* actor, float& speed)
{
    auto property = Property<FMapProperty>(actor->GetClassPrivate(), STR("instanceScalarEditableVariables"));
    if (!property || !property->GetKeyProp()->IsA<FNameProperty>() ||
        !property->GetValueProp()->IsA<FStructProperty>()) return false;
    const auto& map = property->GetPropertyValue(property->ContainerPtrToValuePtr<void>(actor));
    if (map.Num() > 256 || map.GetMaxIndex() > 1024) return false;
    auto key_property = static_cast<FNameProperty*>(property->GetKeyProp());
    auto value_property = static_cast<FStructProperty*>(property->GetValueProp());
    auto value_type = value_property->GetStruct().Get();
    if (!value_type) return false;
    // The UDStruct member suffix is asset-authored, not a C++ struct layout.
    auto value = Property<FFloatProperty>(value_type, STR("value_2_B8A637DE46D897A76BABA5B91F0706A9"));
    if (!value) return false;
    static const FName speed_key(STR("speed"));
    for (int32_t index = 0; index < map.GetMaxIndex(); ++index)
    {
        if (!map.IsValidIndex(index)) continue;
        auto pair = static_cast<const uint8_t*>(map.GetData(index, property->GetMapLayout()));
        if (key_property->GetPropertyValue(pair) != speed_key) continue;
        auto storage = value->ContainerPtrToValuePtr<void>(pair + property->GetMapLayout().ValueOffset);
        speed = value->GetPropertyValue(storage);
        return std::isfinite(speed);
    }
    return false;
}
}

namespace LevelStateSync
{
bool override_motion(RC::Unreal::UObject* actor, const RC::StringType& function_name,
                     double level_seconds, bool& keep_native)
{
    using namespace RC::Unreal;
    keep_native = false;
    if (!actor || !std::isfinite(level_seconds) || level_seconds < 0 ||
        actor->HasAnyFlags(static_cast<EObjectFlags>(RF_BeginDestroyed | RF_FinishDestroyed | RF_ClassDefaultObject))) return false;
    auto type = actor->GetClassPrivate();
    const auto class_name = type->GetName();
    if (class_name == STR("beamTrap_C") && function_name == STR("updateLocation"))
    {
        float speed{}, width{}, offset{};
        if (!Float(type, actor, STR("trapSpeed"), speed) ||
            !Float(type, actor, STR("movementWidth"), width) ||
            !Float(type, actor, STR("movementOffset"), offset) || speed <= 0 || width <= 0) return false;
        // Gameplay graph uses (trapSpeed * 2 / movementWidth) * 1110,
        // then the same offset triangle wave as a piston. Editor preview's
        // delta-based 1100 multiplier is deliberately not copied here.
        float alpha = static_cast<float>(RunwayMP::piston_phase(level_seconds,
            (double(speed) * 2.0 / width) * 1110.0, offset));
        if (alpha < 0 || !Float(type, actor, STR("movementAlpha"), alpha, true)) return false;
        keep_native = true;
        return true;
    }
    if ((class_name == STR("piston_C") || class_name == STR("rotor_C")) &&
        function_name == STR("calculateNewAlpha"))
    {
        float speed{}, offset{};
        if (!MotionSpeed(actor, speed) || !Float(type, actor, STR("offset"), offset) ||
            speed <= 0 || speed > 1000) return false;
        float alpha = static_cast<float>(class_name == STR("piston_C")
            ? RunwayMP::piston_phase(level_seconds, speed, offset)
            : RunwayMP::rotor_phase(level_seconds, speed, offset));
        if (!std::isfinite(alpha)) return false;
        // ReceiveTick still calls updatePistonLocation/updateRotorRotation,
        // keeping attached pieces and collision on the native update path.
        return Float(type, actor, STR("movementAlpha"), alpha, true);
    }
    if (class_name == STR("spinDecor_C") && function_name == STR("ReceiveTick"))
    {
        auto base = Property<FStructProperty>(type, STR("baseRot"));
        if (!base || !base->GetStruct().Get()) return false;
        auto data = base->ContainerPtrToValuePtr<void>(actor);
        float pitch{}, yaw{}, roll{};
        if (!Float(base->GetStruct().Get(), data, STR("Pitch"), pitch) ||
            !Float(base->GetStruct().Get(), data, STR("Yaw"), yaw) ||
            !Float(base->GetStruct().Get(), data, STR("Roll"), roll)) return false;
        // Native graph: TransformRotation(baseRot, MakeRotator(timer % 20 * 20, 0, 0)).
        // Its added rotation is around local X, equivalent to adding Euler roll.
        FRotator rotation{pitch, yaw, roll + std::fmod(level_seconds, 20.0) * 20.0};
        static_cast<AActor*>(actor)->K2_SetActorRotation(rotation, false);
        return true;
    }
    return false;
}
}
