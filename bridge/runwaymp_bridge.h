#pragma once

#include <cstddef>
#include <cstdint>

// Stable, C-compatible surface consumed by the Rust client.  The bridge owns
// no game policy: it only resolves UE4SS v3.0.1 objects and reflected calls.
extern "C" {

// Called by the Rust DLL's UE4SS exports.  The returned pointer is opaque to
// Rust and is only handed back to rm_uninstall.
void* rm_start();
void rm_uninstall(void* mod);

enum RmValueKind : std::uint32_t {
    RM_NULL = 0, RM_OBJECT = 1, RM_BOOL = 2, RM_I32 = 3, RM_U32 = 4,
    RM_F32 = 5, RM_STRING = 6, RM_VEC2 = 7, RM_VEC3 = 8, RM_ROT3 = 9,
    RM_COLOR4 = 10, RM_MARGIN4 = 11, RM_BLOB = 12, RM_NAME = 13, RM_TEXT = 14,
    RM_PROPERTY = 15, RM_INTVEC3 = 16,
};

struct RmValue {
    std::uint32_t kind;
    std::uint32_t reserved;
    std::uint64_t object;
    double number;
    const void* data;
    std::size_t len;
};

struct RmArg {
    const char* name;
    RmValue value;
};

struct RmOutput {
    const char* name;
    RmValue* value;
    char* text;
    std::size_t cap;
};

static_assert(sizeof(RmValue) == 40 && offsetof(RmValue, object) == 8 &&
              offsetof(RmValue, number) == 16 && offsetof(RmValue, data) == 24 &&
              offsetof(RmValue, len) == 32, "RmValue ABI drift");
static_assert(sizeof(RmArg) == 48 && offsetof(RmArg, value) == 8, "RmArg ABI drift");
static_assert(sizeof(RmOutput) == 32 && offsetof(RmOutput, value) == 8 &&
              offsetof(RmOutput, text) == 16 && offsetof(RmOutput, cap) == 24, "RmOutput ABI drift");

std::uint64_t rm_find_first(const char* class_name);
std::uint64_t rm_find(const char* object_name);
std::uint64_t rm_load_asset(const char* object_path);
bool rm_valid(std::uint64_t handle);
void rm_release(std::uint64_t handle);
bool rm_read(std::uint64_t handle, const char* property_path, RmValue* out, char* text, std::size_t cap);
bool rm_write(std::uint64_t handle, const char* property_path, const RmValue* value);
bool rm_invoke(std::uint64_t handle, const char* function_name, const RmArg* args, std::size_t count,
               const char* result_path, RmValue* out, char* text, std::size_t cap);
bool rm_invoke_multi(std::uint64_t handle, const char* function_name, const RmArg* args, std::size_t count,
                     RmOutput* outputs, std::size_t output_count);
std::uint64_t rm_prepare(std::uint64_t handle, const char* function_name);
bool rm_param_write(std::uint64_t frame, const char* property_path, const RmValue* value);
bool rm_param_copy(std::uint64_t destination_frame, const char* destination_path,
                   std::uint64_t source_frame, const char* source_path);
bool rm_call(std::uint64_t frame);
bool rm_param_read(std::uint64_t frame, const char* property_path, RmValue* out, char* text, std::size_t cap);
void rm_frame_release(std::uint64_t frame);
std::uint64_t rm_new_object(std::uint64_t class_handle, std::uint64_t outer_handle);
std::uint64_t rm_spawn(std::uint64_t class_handle, std::uint64_t world_handle, const float* pos3, const float* rot3);
bool rm_name(std::uint64_t handle, bool full, char* text, std::size_t cap);
std::uint64_t rm_world(std::uint64_t context_handle);
std::uint64_t rm_class(std::uint64_t handle);
std::size_t rm_array_len(std::uint64_t handle, const char* property_path);
std::uint64_t rm_array_object(std::uint64_t handle, const char* property_path, std::size_t index);
bool rm_array_f32_read(std::uint64_t handle, const char* property_path, float* values, std::size_t* in_out_len);
bool rm_array_f32_write(std::uint64_t handle, const char* property_path, const float* values, std::size_t len);
bool rm_export_text(std::uint64_t handle, const char* property_path, char* text, std::size_t cap);
void rm_log(const char* message);
bool rm_hook(const char* class_path, const char* function_name, bool wake_after);
bool rm_guard_script(const char* class_path, const char* function_name);
void rm_unhook_all();

}
