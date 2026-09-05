#include "VehicleCollision.hpp"

#include <Unreal/AActor.hpp>
#include <Unreal/CoreUObject/UObject/Class.hpp>
#include <Unreal/CoreUObject/UObject/UnrealType.hpp>
#include <Unreal/FWeakObjectPtr.hpp>
#include <vector>
#include <algorithm>
#include <cmath>

namespace
{
using namespace RC::Unreal;

constexpr uint8_t CollisionIgnore = 0;
constexpr uint8_t CollisionBlock = 2;
constexpr uint8_t CollisionPhysicsOnly = 2;
constexpr uint8_t CollisionVehicle = 6;
constexpr const wchar_t* WheelNames[]{
    STR("wheelFrontRight"), STR("wheelFrontLeft"),
    STR("wheelBackRight"), STR("wheelBackLeft")};

bool Valid(UObject* object)
{
    return object && !object->HasAnyFlags(static_cast<EObjectFlags>(
        RF_BeginDestroyed | RF_FinishDestroyed | RF_ClassDefaultObject));
}

template <typename T>
T* Property(UStruct* type, const wchar_t* name)
{
    if (!type) return nullptr;
    auto property = type->GetPropertyByNameInChain(name);
    return property && property->IsA<T>() ? static_cast<T*>(property) : nullptr;
}

UObject* Object(UObject* owner, const wchar_t* name)
{
    if (!Valid(owner)) return nullptr;
    auto property = Property<FObjectProperty>(owner->GetClassPrivate(), name);
    if (!property) return nullptr;
    auto storage = property->ContainerPtrToValuePtr<void>(owner);
    auto value = storage ? property->GetObjectPropertyValue(storage) : nullptr;
    return Valid(value) ? value : nullptr;
}

// ProcessEvent parameters can own FString/TArray values.  Initialize and
// destroy each reflected parameter rather than treating the byte buffer as a
// C struct.  All collision calls below are scalar-only, but this keeps the
// bridge safe if the game changes a default parameter type.
class Parameters
{
public:
    explicit Parameters(UFunction* function) : m_function(function)
    {
        if (!function || function->GetPropertiesSize() <= 0 ||
            function->GetPropertiesSize() > 1024 * 1024) return;
        m_data.resize(function->GetPropertiesSize());
        for (auto property : function->ForEachProperty())
            if (property->HasAnyPropertyFlags(CPF_Parm))
                property->InitializeValue_InContainer(m_data.data());
    }
    ~Parameters()
    {
        if (!m_data.empty())
            for (auto property : m_function->ForEachProperty())
                if (property->HasAnyPropertyFlags(CPF_Parm))
                    property->DestroyValue_InContainer(m_data.data());
    }
    void* data() { return m_data.empty() ? nullptr : m_data.data(); }

private:
    UFunction* m_function{};
    std::vector<uint8_t> m_data;
};

bool SetByte(UFunction* function, void* data, const wchar_t* name, uint8_t value)
{
    auto property = Property<FByteProperty>(function, name);
    if (!property || !data) return false;
    property->SetPropertyValue(property->ContainerPtrToValuePtr<void>(data), value);
    return true;
}

bool SetBool(UFunction* function, void* data, const wchar_t* name, bool value)
{
    auto property = Property<FBoolProperty>(function, name);
    if (!property || !data) return false;
    property->SetPropertyValue(property->ContainerPtrToValuePtr<void>(data), value);
    return true;
}

bool SetObject(UFunction* function, void* data, const wchar_t* name, UObject* value)
{
    auto property = Property<FObjectProperty>(function, name);
    if (!property || !data || !Valid(value)) return false;
    property->SetObjectPropertyValue(property->ContainerPtrToValuePtr<void>(data), value);
    return true;
}

bool CallOneByte(UObject* object, const wchar_t* name, const wchar_t* parameter, uint8_t value)
{
    if (!Valid(object)) return false;
    auto function = object->GetFunctionByNameInChain(name);
    Parameters params(function);
    if (!params.data() || !SetByte(function, params.data(), parameter, value)) return false;
    object->ProcessEvent(function, params.data());
    return true;
}

bool CallOneBool(UObject* object, const wchar_t* name, const wchar_t* parameter, bool value)
{
    if (!Valid(object)) return false;
    auto function = object->GetFunctionByNameInChain(name);
    Parameters params(function);
    if (!params.data() || !SetBool(function, params.data(), parameter, value)) return false;
    object->ProcessEvent(function, params.data());
    return true;
}

bool CallPhysicsAsset(UObject* object, UObject* physics_asset)
{
    if (!Valid(object) || !Valid(physics_asset)) return false;
    auto function = object->GetFunctionByNameInChain(STR("SetPhysicsAsset"));
    Parameters params(function);
    if (!params.data() ||
        !SetObject(function, params.data(), STR("NewPhysicsAsset"), physics_asset) ||
        !SetBool(function, params.data(), STR("bForceReInit"), true)) return false;
    object->ProcessEvent(function, params.data());
    return true;
}

bool ReadByteReturn(UObject* object, const wchar_t* name, uint8_t& result)
{
    if (!Valid(object)) return false;
    auto function = object->GetFunctionByNameInChain(name);
    Parameters params(function);
    auto property = Property<FByteProperty>(function, STR("ReturnValue"));
    if (!params.data() || !property) return false;
    object->ProcessEvent(function, params.data());
    result = property->GetPropertyValue(property->ContainerPtrToValuePtr<void>(params.data()));
    return true;
}

bool ReadResponse(UObject* mesh, uint8_t& result)
{
    if (!Valid(mesh)) return false;
    auto function = mesh->GetFunctionByNameInChain(STR("GetCollisionResponseToChannel"));
    Parameters params(function);
    auto channel = Property<FByteProperty>(function, STR("Channel"));
    auto returned = Property<FByteProperty>(function, STR("ReturnValue"));
    if (!params.data() || !channel || !returned) return false;
    channel->SetPropertyValue(channel->ContainerPtrToValuePtr<void>(params.data()), CollisionVehicle);
    mesh->ProcessEvent(function, params.data());
    result = returned->GetPropertyValue(returned->ContainerPtrToValuePtr<void>(params.data()));
    return true;
}

bool HasChassisBone(UObject* mesh)
{
    if (!Valid(mesh)) return false;
    auto function = mesh->GetFunctionByNameInChain(STR("GetBoneIndex"));
    Parameters params(function);
    auto bone = Property<FNameProperty>(function, STR("BoneName"));
    auto returned = Property<FIntProperty>(function, STR("ReturnValue"));
    if (!params.data() || !bone || !returned) return false;
    bone->SetPropertyValue(bone->ContainerPtrToValuePtr<void>(params.data()), FName(STR("ohwowArma")));
    mesh->ProcessEvent(function, params.data());
    return returned->GetPropertyValue(returned->ContainerPtrToValuePtr<void>(params.data())) >= 0;
}

bool IsExpectedNewCar(UObject* car)
{
    if (!Valid(car) || !car->GetClassPrivate()) return false;
    return car->GetClassPrivate()->GetFullName().contains(STR("newCar_C"));
}

bool IsExpectedPhysicsAsset(UObject* asset)
{
    return Valid(asset) && asset->GetFullName().contains(STR("newCarPhys"));
}

bool SetActorCollision(UObject* actor, bool enabled)
{
    if (!Valid(actor)) return false;
    auto function = actor->GetFunctionByNameInChain(STR("SetActorEnableCollision"));
    Parameters params(function);
    if (!params.data() || !SetBool(function, params.data(), STR("bNewActorEnableCollision"), enabled)) return false;
    actor->ProcessEvent(function, params.data());
    return true;
}

bool ConfigureKinematicWheel(UObject* wheel)
{
    // The game's ghost wheel components are StaticMeshComponents. They are
    // visual-only by default, but their own mesh supplies an existing convex
    // shape. Keep them kinematic and Vehicle-only: the local simulated
    // chassis can resolve against the remote wheel shape, while the remote
    // ghost itself never gains a simulated wheel body.
    if (!Valid(wheel) || !Object(wheel, STR("StaticMesh")) ||
        !CallOneByte(wheel, STR("SetCollisionEnabled"), STR("NewType"), CollisionIgnore)) return false;
    if (!CallOneBool(wheel, STR("SetSimulatePhysics"), STR("bSimulate"), false) ||
        !CallOneBool(wheel, STR("SetEnableGravity"), STR("bGravityEnabled"), false) ||
        !CallOneBool(wheel, STR("SetGenerateOverlapEvents"), STR("bInGenerateOverlapEvents"), false) ||
        !CallOneByte(wheel, STR("SetCollisionResponseToAllChannels"), STR("NewResponse"), CollisionIgnore) ||
        !CallOneByte(wheel, STR("SetCollisionObjectType"), STR("Channel"), CollisionVehicle)) return false;
    auto function = wheel->GetFunctionByNameInChain(STR("SetCollisionResponseToChannel"));
    Parameters params(function);
    auto channel = Property<FByteProperty>(function, STR("Channel"));
    auto response = Property<FByteProperty>(function, STR("NewResponse"));
    if (!params.data() || !channel || !response) return false;
    channel->SetPropertyValue(channel->ContainerPtrToValuePtr<void>(params.data()), CollisionVehicle);
    response->SetPropertyValue(response->ContainerPtrToValuePtr<void>(params.data()), CollisionBlock);
    wheel->ProcessEvent(function, params.data());
    return CallOneByte(wheel, STR("SetCollisionEnabled"), STR("NewType"), CollisionPhysicsOnly);
}

void SetRemoteWheelCollision(UObject* ghost, uint8_t collision_enabled)
{
    if (!Valid(ghost)) return;
    for (auto name : WheelNames)
        if (auto wheel = Object(ghost, name); wheel && Object(wheel, STR("StaticMesh")))
            CallOneByte(wheel, STR("SetCollisionEnabled"), STR("NewType"), collision_enabled);
}

bool ConfigureRemoteWheels(UObject* ghost)
{
    if (!Valid(ghost)) return false;
    for (auto name : WheelNames)
    {
        auto wheel = Object(ghost, name);
        // Missing cosmetic geometry should not remove working chassis
        // contact. Never enable a wheel unless its whole setup succeeded.
        if (!wheel) continue;
        if (!CallOneByte(wheel, STR("SetCollisionEnabled"), STR("NewType"), CollisionIgnore)) return false;
        if (!ConfigureKinematicWheel(wheel) &&
            !CallOneByte(wheel, STR("SetCollisionEnabled"), STR("NewType"), CollisionIgnore)) return false;
    }
    return true;
}

bool ReadVector(UFunction* function, void* data, const wchar_t* name,
                std::array<double, 3>& result)
{
    auto property = Property<FStructProperty>(function, name);
    if (!property || !data) return false;
    auto type = property->GetStruct().Get();
    auto storage = property->ContainerPtrToValuePtr<void>(data);
    const wchar_t* axes[]{STR("X"), STR("Y"), STR("Z")};
    for (size_t axis = 0; axis < 3; ++axis)
    {
        auto field = Property<FFloatProperty>(type, axes[axis]);
        if (!field || !storage) return false;
        result[axis] = field->GetPropertyValue(field->ContainerPtrToValuePtr<void>(storage));
        if (!std::isfinite(result[axis])) return false;
    }
    return true;
}

bool VectorReturn(UObject* object, const wchar_t* name, std::array<double, 3>& result)
{
    if (!Valid(object)) return false;
    auto function = object->GetFunctionByNameInChain(name);
    Parameters params(function);
    if (!params.data()) return false;
    object->ProcessEvent(function, params.data());
    return ReadVector(function, params.data(), STR("ReturnValue"), result);
}
}

namespace VehicleCollision
{
bool capture_wheels(UObject* car, std::array<RunwayMP::WheelContact::Wheel, 4>& wheels)
{
    for (size_t index = 0; index < 4; ++index)
    {
        auto wheel = Object(car, WheelNames[index]);
        if (!wheel || !Object(wheel, STR("StaticMesh")) ||
            !VectorReturn(wheel, STR("K2_GetComponentLocation"), wheels[index].center)) return false;
        std::array<double, 3> scale{}, minimum{}, maximum{};
        if (!VectorReturn(wheel, STR("K2_GetComponentScale"), scale)) return false;
        auto function = wheel->GetFunctionByNameInChain(STR("GetLocalBounds"));
        Parameters params(function);
        if (!params.data()) return false;
        wheel->ProcessEvent(function, params.data());
        if (!ReadVector(function, params.data(), STR("Min"), minimum) ||
            !ReadVector(function, params.data(), STR("Max"), maximum)) return false;
        // Stock tire axes: X/Z are radial, Y is the axle. This is a bounded
        // spherical approximation, not a replacement suspension/tire solver.
        const double radius = std::max((maximum[0] - minimum[0]) * std::abs(scale[0]),
                                       (maximum[2] - minimum[2]) * std::abs(scale[2])) * .5;
        if (!std::isfinite(radius) || radius < 10 || radius > 150) return false;
        wheels[index].radius = radius;
    }
    return true;
}

bool wheel_velocities(UObject* car, const std::array<RunwayMP::WheelContact::Wheel, 4>& wheels,
    std::array<std::array<double, 3>, 4>& velocities)
{
    auto mesh = Object(car, STR("Mesh"));
    if (!mesh) return false;
    auto function = mesh->GetFunctionByNameInChain(STR("GetPhysicsLinearVelocityAtPoint"));
    Parameters params(function);
    auto bone = Property<FNameProperty>(function, STR("BoneName"));
    auto point = Property<FStructProperty>(function, STR("Point"));
    if (!params.data() || !bone || !point) return false;
    bone->SetPropertyValue(bone->ContainerPtrToValuePtr<void>(params.data()), FName(STR("ohwowArma")));
    auto point_type = point->GetStruct().Get();
    auto point_data = point->ContainerPtrToValuePtr<void>(params.data());
    const wchar_t* axes[]{STR("X"), STR("Y"), STR("Z")};
    for (size_t index = 0; index < 4; ++index)
    {
        for (size_t axis = 0; axis < 3; ++axis)
        {
            auto field = Property<FFloatProperty>(point_type, axes[axis]);
            if (!field || !point_data || !std::isfinite(wheels[index].center[axis])) return false;
            field->SetPropertyValue(field->ContainerPtrToValuePtr<void>(point_data),
                static_cast<float>(wheels[index].center[axis]));
        }
        mesh->ProcessEvent(function, params.data());
        if (!ReadVector(function, params.data(), STR("ReturnValue"), velocities[index])) return false;
    }
    return true;
}

bool LocalSettings::enable_local(UObject* car)
{
    if (!IsExpectedNewCar(car)) return false;
    auto mesh = Object(car, STR("Mesh"));
    if (!mesh || !HasChassisBone(mesh)) return false;

    uint8_t object_type{};
    if (!ReadByteReturn(mesh, STR("GetCollisionObjectType"), object_type) ||
        object_type != CollisionVehicle) return false;

    if (m_captured && m_mesh.Get() == mesh && m_changed) return true;
    if (!m_captured)
    {
        uint8_t response{};
        if (!ReadResponse(mesh, response)) return false;
        m_mesh = mesh;
        m_vehicle_response = response;
        m_captured = true;
    }
    else if (m_mesh.Get() != mesh)
    {
        // A respawn creates a different mesh. Restore first while its weak
        // reference is still valid, then capture the new car cleanly.
        restore_local();
        return enable_local(car);
    }

    // SetCollisionResponseToChannel has two byte parameters.  Use a dedicated
    // reflected packet so neither enum layout nor parameter padding is guessed.
    auto function = mesh->GetFunctionByNameInChain(STR("SetCollisionResponseToChannel"));
    Parameters params(function);
    auto channel = Property<FByteProperty>(function, STR("Channel"));
    auto response = Property<FByteProperty>(function, STR("NewResponse"));
    if (!params.data() || !channel || !response) return false;
    channel->SetPropertyValue(channel->ContainerPtrToValuePtr<void>(params.data()), CollisionVehicle);
    response->SetPropertyValue(response->ContainerPtrToValuePtr<void>(params.data()), CollisionBlock);
    m_changed = true;
    mesh->ProcessEvent(function, params.data());
    return true;
}

void LocalSettings::restore_local()
{
    auto mesh = m_mesh.Get();
    if (m_captured && m_changed && Valid(mesh))
    {
        auto function = mesh->GetFunctionByNameInChain(STR("SetCollisionResponseToChannel"));
        Parameters params(function);
        auto channel = Property<FByteProperty>(function, STR("Channel"));
        auto response = Property<FByteProperty>(function, STR("NewResponse"));
        if (params.data() && channel && response)
        {
            channel->SetPropertyValue(channel->ContainerPtrToValuePtr<void>(params.data()), CollisionVehicle);
            response->SetPropertyValue(response->ContainerPtrToValuePtr<void>(params.data()), m_vehicle_response);
            mesh->ProcessEvent(function, params.data());
        }
    }
    m_mesh.Reset();
    m_captured = false;
    m_changed = false;
}

bool configure_remote(UObject* ghost, UObject* local_car)
{
    if (!IsExpectedNewCar(local_car) || !SetActorCollision(ghost, false)) return false;
    auto remote_mesh = Object(ghost, STR("Mesh"));
    auto local_mesh = Object(local_car, STR("Mesh"));
    if (!remote_mesh || !local_mesh || !HasChassisBone(local_mesh)) return false;
    auto physics_asset = Object(local_mesh, STR("PhysicsAssetOverride"));
    if (!physics_asset) physics_asset = Object(local_mesh, STR("PhysicsAsset"));
    if (!IsExpectedPhysicsAsset(physics_asset) || !CallPhysicsAsset(remote_mesh, physics_asset) ||
        !HasChassisBone(remote_mesh)) return false;

    // A non-simulating skeletal mesh is kinematic. It supplies bodies to the
    // local car's simulation but never responds to forces or drives ghost state.
    if (!CallOneBool(remote_mesh, STR("SetSimulatePhysics"), STR("bSimulate"), false) ||
        !CallOneBool(remote_mesh, STR("SetAllBodiesSimulatePhysics"), STR("bNewSimulate"), false) ||
        !CallOneBool(remote_mesh, STR("SetEnableGravity"), STR("bGravityEnabled"), false) ||
        !CallOneBool(remote_mesh, STR("SetGenerateOverlapEvents"), STR("bInGenerateOverlapEvents"), false) ||
        !CallOneByte(remote_mesh, STR("SetCollisionResponseToAllChannels"), STR("NewResponse"), CollisionIgnore) ||
        !CallOneByte(remote_mesh, STR("SetCollisionObjectType"), STR("Channel"), CollisionVehicle)) return false;

    auto response_function = remote_mesh->GetFunctionByNameInChain(STR("SetCollisionResponseToChannel"));
    Parameters response(response_function);
    auto channel = Property<FByteProperty>(response_function, STR("Channel"));
    auto value = Property<FByteProperty>(response_function, STR("NewResponse"));
    if (!response.data() || !channel || !value) return false;
    channel->SetPropertyValue(channel->ContainerPtrToValuePtr<void>(response.data()), CollisionVehicle);
    value->SetPropertyValue(value->ContainerPtrToValuePtr<void>(response.data()), CollisionBlock);
    remote_mesh->ProcessEvent(response_function, response.data());

    if (!CallOneByte(remote_mesh, STR("SetCollisionEnabled"), STR("NewType"), CollisionPhysicsOnly)) return false;
    // Keep the actor disabled here. A later contact transition re-runs wheel
    // setup and only enables the actor once each wheel is safe or disabled.
    ConfigureRemoteWheels(ghost);
    return true;
}

bool set_remote_enabled(UObject* ghost, bool enabled)
{
    auto mesh = Object(ghost, STR("Mesh"));
    if (!mesh) return false;
    if (!enabled)
    {
        SetRemoteWheelCollision(ghost, CollisionIgnore);
        const bool mesh_disabled = CallOneByte(mesh, STR("SetCollisionEnabled"), STR("NewType"), CollisionIgnore);
        const bool actor_disabled = SetActorCollision(ghost, false);
        return mesh_disabled && actor_disabled;
    }
    if (!SetActorCollision(ghost, false) ||
        !CallOneByte(mesh, STR("SetCollisionEnabled"), STR("NewType"), CollisionPhysicsOnly)) return false;
    if (!ConfigureRemoteWheels(ghost))
    {
        // A remote wheel can be rebuilt by cosmetic application. Do not leave
        // a previously configured (or default) component live if the current
        // wheel set cannot be configured fully.
        SetRemoteWheelCollision(ghost, CollisionIgnore);
        CallOneByte(mesh, STR("SetCollisionEnabled"), STR("NewType"), CollisionIgnore);
        SetActorCollision(ghost, false);
        return false;
    }
    return SetActorCollision(ghost, true);
}
}
