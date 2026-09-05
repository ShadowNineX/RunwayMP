#pragma once
#include <Unreal/UObject.hpp>

namespace LevelStateSync
{
// Returns true when shared phase was applied. keep_native permits functions
// that consume corrected phase to run their ordinary collision/effect updates.
bool override_motion(RC::Unreal::UObject* actor, const RC::StringType& function_name,
                     double level_seconds, bool& keep_native);
}
