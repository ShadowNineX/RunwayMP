#pragma once

#include <cstdint>

namespace runwaymp::bridge {

struct ObjectIdentity {
    std::uintptr_t address{};
    std::int32_t index{-1};
    std::uint32_t generation{1};
    bool occupied{};
    bool had_native_serial{};

    bool bind(std::uintptr_t new_address, std::int32_t new_index, bool had_serial) {
        if (new_address == 0 || new_index < 0 || generation == 0) {
            return false;
        }

        address = new_address;
        index = new_index;
        occupied = true;
        had_native_serial = had_serial;
        return true;
    }

    bool matches_handle(std::uint32_t supplied_generation) const {
        return occupied && generation != 0 && supplied_generation == generation;
    }

    bool matches_slot(std::uintptr_t actual_address, bool item_valid, bool native_serial_matches) const {
        if (!occupied || actual_address != address || !item_valid) {
            return false;
        }

        return !had_native_serial || native_serial_matches;
    }

    bool matches_deleted(std::uintptr_t deleted_address, std::int32_t deleted_index) const {
        return occupied && deleted_address == address && deleted_index == index;
    }

    void observe_native_serial(bool available) {
        if (occupied && available) {
            had_native_serial = true;
        }
    }

    void invalidate() {
        address = 0;
        index = -1;
        occupied = false;
        had_native_serial = false;

        if (generation != 0) {
            generation = generation == UINT32_MAX ? 0 : generation + 1;
        }
    }

    bool reusable() const {
        return generation != 0;
    }
};

} // namespace runwaymp::bridge
