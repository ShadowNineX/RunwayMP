#include "VehicleVisuals.hpp"
#include "CosmeticDescriptor.hpp"
#include "../../Network/VehicleValidation.hpp"
#include <Helpers/String.hpp>
#include <DynamicOutput/DynamicOutput.hpp>
#include <Unreal/CoreUObject/UObject/Class.hpp>
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/CoreUObject/UObject/FStrProperty.hpp>
#include <Unreal/FSoftObjectPath.hpp>
#include <Unreal/UObjectGlobals.hpp>
#include <Unreal/FWeakObjectPtr.hpp>
#include <Unreal/AActor.hpp>
#include <algorithm>
#include <cmath>
#include <chrono>
#include <vector>
#include <unordered_map>

namespace
{
using namespace RC::Unreal;
bool Valid(UObject* object)
{
    return object && !object->HasAnyFlags(static_cast<EObjectFlags>(
        RF_BeginDestroyed | RF_FinishDestroyed | RF_ClassDefaultObject));
}

FProperty* Field(UStruct* type, const wchar_t* name)
{
    if (!type) return nullptr;
    struct Fields { FWeakObjectPtr owner; std::unordered_map<RC::StringType, FProperty*> properties; };
    static std::unordered_map<UStruct*, Fields> cache;
    if (cache.size() > 128) cache.clear();
    auto& fields = cache[type];
    if (fields.owner.Get() != type) { fields.properties.clear(); fields.owner = type; }
    if (auto found = fields.properties.find(name); found != fields.properties.end()) return found->second;
    if (auto property = type->GetPropertyByNameInChain(name)) return fields.properties[name] = property;
    const RC::StringType prefix = RC::StringType{name} + STR("_");
    for (auto property : type->ForEachProperty())
        if (property->GetName().starts_with(prefix)) return fields.properties[name] = property;
    return fields.properties[name] = nullptr;
}

template<typename T> T* Property(UStruct* type, const wchar_t* name)
{
    auto property = Field(type, name);
    return property && property->IsA<T>() ? static_cast<T*>(property) : nullptr;
}

UObject* Object(UObject* owner, const wchar_t* name)
{
    if (!Valid(owner)) return nullptr;
    auto property = Property<FObjectProperty>(owner->GetClassPrivate(), name);
    if (!property) return nullptr;
    auto value = property->ContainerPtrToValuePtr<void>(owner);
    return value ? property->GetObjectPropertyValue(value) : nullptr;
}

bool Float(UStruct* type, void* data, const wchar_t* name, float& out, bool write = false)
{
    auto property = Property<FFloatProperty>(type, name);
    if (!property || !data) return false;
    auto value = property->ContainerPtrToValuePtr<void>(data);
    if (write) property->SetPropertyValue(value, out);
    else out = property->GetPropertyValue(value);
    return true;
}

bool Bool(UStruct* type, void* data, const wchar_t* name, bool value = false, bool write = false)
{
    auto property = Property<FBoolProperty>(type, name);
    if (!property || !data) return false;
    auto address = property->ContainerPtrToValuePtr<void>(data);
    if (write) property->SetPropertyValue(address, value);
    return write ? value : property->GetPropertyValue(address);
}

bool Array(UStruct* type, void* data, const wchar_t* name, float* values, bool write = false, int count = 4)
{
    auto property = Property<FArrayProperty>(type, name);
    if (!property || !data || !property->GetInner()->IsA<FFloatProperty>()) return false;
    FScriptArrayHelper array(property, property->ContainerPtrToValuePtr<void>(data));
    if (write && array.Num() != count)
    {
        // UE4 arrays use the engine heap. Avoid the SDK's generic Resize path,
        // whose unused UE5 memory-image allocator is not exported by UE4SS.
        TArray<float> initial;
        for (int index = 0; index < count; ++index) initial.Add(values[index]);
        property->CopyCompleteValue(property->ContainerPtrToValuePtr<void>(data), &initial);
        return true;
    }
    if (array.Num() < count || array.Num() > 32) return false;
    auto inner = static_cast<FFloatProperty*>(property->GetInner());
    for (int index = 0; index < count; ++index)
        if (write) inner->SetPropertyValue(array.GetRawPtr(index), values[index]);
        else values[index] = inner->GetPropertyValue(array.GetRawPtr(index));
    return true;
}

UObject* AnimInstance(UObject* car)
{
    auto mesh = Object(car, STR("Mesh"));
    if (!Valid(mesh)) return nullptr;
    if (auto instance = Object(mesh, STR("AnimScriptInstance")); Valid(instance)) return instance;
    auto function = mesh->GetFunctionByNameInChain(STR("GetAnimInstance"));
    if (!function) return nullptr;
    struct { UObject* result{}; } params;
    mesh->ProcessEvent(function, &params);
    return params.result;
}

// Function layouts are reflected: Blueprint structs contain owning FString/
// TArray values and cannot be copied as packets or guessed from UE5 wrappers.
class Parameters
{
    UFunction* m_function{};
    std::vector<uint8_t> m_data;
public:
    explicit Parameters(UFunction* function) : m_function(function)
    {
        if (!function || function->GetPropertiesSize() <= 0 || function->GetPropertiesSize() > 1024 * 1024) return;
        m_data.resize(function->GetPropertiesSize());
        for (auto property : function->ForEachProperty())
            if (property->HasAnyPropertyFlags(CPF_Parm)) property->InitializeValue_InContainer(m_data.data());
    }
    ~Parameters()
    {
        if (!m_data.empty())
            for (auto property : m_function->ForEachProperty())
                if (property->HasAnyPropertyFlags(CPF_Parm)) property->DestroyValue_InContainer(m_data.data());
    }
    void* data() { return m_data.empty() ? nullptr : m_data.data(); }
};

std::string Utf8(const FString& value)
{
    return RC::to_utf8_string(std::basic_string_view<TCHAR>{*value, static_cast<size_t>(value.Len())});
}

void Call(UObject* object, const wchar_t* name)
{
    if (!Valid(object)) return;
    if (auto function = object->GetFunctionByNameInChain(name)) object->ProcessEvent(function, nullptr);
}

void SetActive(UObject* component, bool active)
{
    if (!Valid(component)) return;
    auto is_active = component->GetFunctionByNameInChain(STR("IsActive"));
    struct { bool result{}; } current;
    if (is_active) component->ProcessEvent(is_active, &current);
    if (current.result == active) return;
    auto function = component->GetFunctionByNameInChain(active ? STR("Activate") : STR("Deactivate"));
    if (function) { struct { bool reset{}; } params; component->ProcessEvent(function, &params); }
}
}

namespace VehicleVisuals
{
bool can_bump(UObject* car)
{
    if (!Valid(car)) return false;
    auto type = car->GetClassPrivate();
    // These are newCar's reflected lifecycle flags. Missing fields fail closed.
    const wchar_t* inactive[]{STR("isDead"), STR("disableTickAndPhysics"),
        STR("isInSpawnAnimation"), STR("outOfZBounds"), STR("reachedTheFinishLine"),
        STR("isStopwatchPausedInSpectateMode")};
    for (auto name : inactive)
        if (!Property<FBoolProperty>(type, name) || Bool(type, car, name)) return false;
    const wchar_t* active[]{STR("isPlayerControllable"), STR("isSimulatingPhysics")};
    for (auto name : active)
        if (!Property<FBoolProperty>(type, name) || !Bool(type, car, name)) return false;
    return Valid(Object(car, STR("Mesh")));
}

bool apply_bump(UObject* car, const std::array<float, 3>& delta_velocity)
{
    if (!can_bump(car)) return false;
    double length_squared = 0;
    for (auto value : delta_velocity)
    {
        if (!std::isfinite(value)) return false;
        length_squared += double(value) * value;
    }
    if (length_squared < 0.0001 || length_squared > 400.0 * 400.0) return false;
    auto mesh = Object(car, STR("Mesh"));
    auto function = mesh->GetFunctionByNameInChain(STR("AddImpulse"));
    auto impulse = Property<FStructProperty>(function, STR("Impulse"));
    auto bone = Property<FNameProperty>(function, STR("BoneName"));
    auto velocity_change = Property<FBoolProperty>(function, STR("bVelChange"));
    Parameters params(function);
    if (!impulse || !bone || !velocity_change || !params.data()) return false;
    auto vector_type = impulse->GetStruct().Get();
    auto vector_data = impulse->ContainerPtrToValuePtr<void>(params.data());
    auto value = delta_velocity;
    if (!Float(vector_type, vector_data, STR("X"), value[0], true) ||
        !Float(vector_type, vector_data, STR("Y"), value[1], true) ||
        !Float(vector_type, vector_data, STR("Z"), value[2], true)) return false;
    // newCarPhys: the main 300 kg chassis body. Wheel bodies do not collide.
    bone->SetPropertyValue(bone->ContainerPtrToValuePtr<void>(params.data()), FName(STR("ohwowArma")));
    velocity_change->SetPropertyValue(velocity_change->ContainerPtrToValuePtr<void>(params.data()), true);
    mesh->ProcessEvent(function, params.data());
    return true;
}

RunwayProtocol::VehicleAnimation capture_animation(UObject* car)
{
    RunwayProtocol::VehicleAnimation result{};
    if (!Valid(car)) return result;
    auto anim = AnimInstance(car);
    static auto last_diagnostic = std::chrono::steady_clock::time_point{};
    auto diagnostic = [&](const wchar_t* reason) {
        const auto now = std::chrono::steady_clock::now();
        if (now - last_diagnostic < std::chrono::seconds(5)) return;
        last_diagnostic = now;
        RC::Output::send(STR("[RunwayMP-Visuals] Animation capture: {}; z={} spin={} hover={} steer={} lift={} bounce={} roll={} pitch={}.\n"),
            reason, result.wheel_z[0], result.wheel_spin[0], result.wheel_hover[0], result.wheel_steer,
            result.drift_lift, result.drift_bounce, result.body_roll, result.body_pitch);
    };
    if (!Valid(anim)) { diagnostic(STR("no local mesh animation instance")); return result; }
    auto type = anim->GetClassPrivate();
    if (!Array(type, anim, STR("currentWheelZOffsets"), result.wheel_z, false, 5)) { diagnostic(STR("wheel offsets unavailable")); return {}; }
    if (!Array(type, anim, STR("wheelRotationValues"), result.wheel_spin)) { diagnostic(STR("wheel rotation unavailable")); return {}; }
    if (!Array(car->GetClassPrivate(), car, STR("hoverValuePerWheel"), result.wheel_hover)) { diagnostic(STR("hover values unavailable")); return {}; }
    Float(type, anim, STR("turnAngle"), result.wheel_steer);
    Float(type, anim, STR("bodyRollAngle"), result.body_roll);
    Float(type, anim, STR("bodyPitchAngle"), result.body_pitch);
    Float(car->GetClassPrivate(), car, STR("driftLiftupEffect"), result.drift_lift);
    Float(car->GetClassPrivate(), car, STR("driftLiftupEffectBounce"), result.drift_bounce);
    for (auto& spin : result.wheel_spin) spin = std::remainder(spin, 360.0f);
    result.wheel_steer = std::remainder(result.wheel_steer, 360.0f);
    result.flags = 1u;
    if (can_bump(car)) result.flags |= 16u;
    if (Bool(car->GetClassPrivate(), car, STR("isDrifting"))) result.flags |= 2u;
    if (Bool(car->GetClassPrivate(), car, STR("isBoosting"))) result.flags |= 4u;
    if (Bool(car->GetClassPrivate(), car, STR("isHovering"))) result.flags |= 8u;
    if (!RunwayMP::valid_vehicle_animation(result)) { diagnostic(STR("out of bounds")); return {}; }
    return result;
}

std::string capture_appearance(UObject* manager)
{
    if (!Valid(manager)) return {};
    auto function = manager->GetFunctionByNameInChain(STR("getLocalCarCosmeticsToStringForLeaderboards"));
    auto property = Property<FStrProperty>(function, STR("outString"));
    Parameters params(function);
    if (!property || !params.data()) return {};
    manager->ProcessEvent(function, params.data());
    const auto& result = property->GetPropertyValue(property->ContainerPtrToValuePtr<void>(params.data()));
    return Utf8(result);
}

bool apply_appearance(UObject* ghost, UObject* manager, const std::string& appearance)
{
    if (!Valid(ghost) || !Valid(manager)) return false;
    std::array<std::string_view, 12> fields;
    if (!parse_appearance(appearance, fields)) return false;
    // Resolve only the three validated visual assets, and require their expected
    // classes before asking the game's converter to build its cosmetic structs.
    const size_t indices[]{6, 10, 11};
    const wchar_t* classes[]{STR("/Script/Engine.MaterialInstance"), STR("/Script/Engine.SkeletalMesh"), STR("/Script/Engine.StaticMesh")};
    for (size_t i = 0; i < 3; ++i)
    {
        const auto field = fields[indices[i]];
        if (i == 0 && (field.empty() || field == "None")) continue;
        const RC::StringType path{field.begin(), field.end()};
        FSoftObjectPath soft_path{FString(path)};
        auto asset = soft_path.TryLoad();
        auto expected = UObjectGlobals::StaticFindObject<UClass*>(nullptr, nullptr, classes[i]);
        if (!asset || !expected || !asset->IsA(expected)) return false;
    }
    auto convert = manager->GetFunctionByNameInChain(STR("convertCosmeticStringToCosmetics"));
    auto initialize = ghost->GetFunctionByNameInChain(STR("initializeCosmetics"));
    auto input = Property<FStrProperty>(convert, STR("inString"));
    auto output = Property<FStructProperty>(convert, STR("ghostCosmetics"));
    Parameters conversion(convert), initialization(initialize);
    if (!input || !output || !conversion.data() || !initialization.data()) return false;
    const RC::StringType text{appearance.begin(), appearance.end()};
    input->SetPropertyValue(input->ContainerPtrToValuePtr<void>(conversion.data()), FString(text));
    manager->ProcessEvent(convert, conversion.data());
    const wchar_t* source_names[]{STR("carWheels"), STR("carBody"), STR("primaryColor"), STR("secondaryColor"), STR("animatedDecal")};
    const wchar_t* target_names[]{STR("wheelCosmetic"), STR("bodyCosmetic"), STR("primaryColorCosmetic"), STR("secondaryColorCosmetic"), STR("animatedDecalCosmetic")};
    auto output_data = output->ContainerPtrToValuePtr<void>(conversion.data());
    auto output_type = output->GetStruct().Get();
    for (size_t i = 0; i < 5; ++i)
    {
        auto source = Property<FStructProperty>(output_type, source_names[i]);
        auto target = Property<FStructProperty>(initialize, target_names[i]);
        if (!source || !target || source->GetStruct().Get() != target->GetStruct().Get()) return false;
        target->CopyCompleteValue(target->ContainerPtrToValuePtr<void>(initialization.data()),
                                  source->ContainerPtrToValuePtr<void>(output_data));
    }
    ghost->ProcessEvent(initialize, initialization.data());
    return true;
}

void apply_animation(UObject* ghost, const RunwayProtocol::VehicleAnimation& animation, float delta_seconds)
{
    if (!Valid(ghost)) return;
    const bool valid = (animation.flags & 1u) != 0;
    auto state = Property<FStructProperty>(ghost->GetClassPrivate(), STR("currentLerpedState"));
    if (!state) return;
    auto state_type = state->GetStruct().Get();
    auto state_data = state->ContainerPtrToValuePtr<void>(ghost);
    auto anim = Property<FStructProperty>(state_type, STR("animData"));
    if (!anim) return;
    auto anim_type = anim->GetStruct().Get();
    auto anim_data = anim->ContainerPtrToValuePtr<void>(state_data);
    const bool was_boosting = Bool(state_type, state_data, STR("isBoosting"));
    const bool was_drifting = Bool(state_type, state_data, STR("isDrifting"));
    auto value = valid ? animation : RunwayProtocol::VehicleAnimation{};
    float previous_hover[4]{};
    Array(anim_type, anim_data, STR("hoverValuePerWheel"), previous_hover);
    const bool hover_changed = !std::equal(std::begin(previous_hover), std::end(previous_hover), std::begin(value.wheel_hover));
    Array(anim_type, anim_data, STR("currentWheelZOffsets"), value.wheel_z, true, 5);
    Array(anim_type, anim_data, STR("wheelRotationValues"), value.wheel_spin, true);
    Array(anim_type, anim_data, STR("hoverValuePerWheel"), value.wheel_hover, true);
    Float(anim_type, anim_data, STR("wheelZAngleOffset"), value.wheel_steer, true);
    Float(anim_type, anim_data, STR("driftLiftupEffect"), value.drift_lift, true);
    Float(anim_type, anim_data, STR("driftLiftupBounce"), value.drift_bounce, true);
    Bool(state_type, state_data, STR("isDrifting"), valid && (animation.flags & 2u), true);
    Bool(state_type, state_data, STR("isBoosting"), valid && (animation.flags & 4u), true);
    Float(ghost->GetClassPrivate(), ghost, STR("DeltaTime"), delta_seconds, true);
    auto instance = AnimInstance(ghost);
    if (Valid(instance))
    {
        auto type = instance->GetClassPrivate();
        auto ghost_ref = Property<FObjectProperty>(type, STR("ghostRef"));
        if (ghost_ref) ghost_ref->SetObjectPropertyValue(ghost_ref->ContainerPtrToValuePtr<void>(instance), ghost);
        Array(type, instance, STR("currentWheelZOffsets"), value.wheel_z, true, 5);
        Array(type, instance, STR("wheelRotationValues"), value.wheel_spin, true);
        Array(type, instance, STR("hovering"), value.wheel_hover, true);
        Float(type, instance, STR("turnAngle"), value.wheel_steer, true);
        Float(type, instance, STR("bodyRollAngle"), value.body_roll, true);
        Float(type, instance, STR("bodyPitchAngle"), value.body_pitch, true);
        Float(type, instance, STR("driftLiftupEffect"), value.drift_lift, true);
        Float(type, instance, STR("driftLiftUpBounce"), value.drift_bounce, true);
    }
    const bool boosting = valid && (animation.flags & 4u);
    if (boosting != was_boosting)
    {
        Call(Object(ghost, STR("Timeline_0")), boosting ? STR("PlayFromStart") : STR("Stop"));
        SetActive(Object(ghost, STR("booster1")), boosting);
        SetActive(Object(ghost, STR("booster2")), boosting);
    }
    const bool drifting = valid && (animation.flags & 2u);
    if (drifting != was_drifting)
    {
        Call(Object(ghost, STR("driftTrigger")), drifting ? STR("PlayFromStart") : STR("Reverse"));
        Call(ghost, drifting ? STR("spawnSplineDriftActor") : STR("deactivateSplineDriftActor"));
    }
    if (hover_changed) Call(ghost, STR("handleHovering"));
}
}
