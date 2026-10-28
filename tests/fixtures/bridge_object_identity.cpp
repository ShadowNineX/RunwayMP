#include "object_identity.hpp"

#include <cassert>
#include <cstdint>
#include <iostream>
#include <limits>

using runwaymp::bridge::ObjectIdentity;

namespace {

void zero_serial_live_object_is_valid() {
    ObjectIdentity identity;
    assert(identity.bind(0x1000, 4, false));
    assert(identity.matches_handle(1));
    assert(identity.matches_slot(0x1000, true, false));
}

void nonzero_serial_mismatch_is_rejected() {
    ObjectIdentity identity;
    assert(identity.bind(0x2000, 5, true));
    assert(!identity.matches_slot(0x2000, true, false));
    assert(identity.matches_slot(0x2000, true, true));
}

void pointer_change_is_rejected() {
    ObjectIdentity identity;
    assert(identity.bind(0x3000, 6, false));
    assert(!identity.matches_slot(0x3001, true, true));
}

void invalid_item_is_rejected() {
    ObjectIdentity identity;
    assert(identity.bind(0x4000, 7, false));
    assert(!identity.matches_slot(0x4000, false, true));
}

void deletion_requires_exact_address_and_index() {
    ObjectIdentity identity;
    assert(identity.bind(0x5000, 8, false));
    assert(identity.matches_deleted(0x5000, 8));
    assert(!identity.matches_deleted(0x5001, 8));
    assert(!identity.matches_deleted(0x5000, 9));
}

void stale_generation_rejects_same_address_and_index_reuse() {
    ObjectIdentity identity;
    assert(identity.bind(0x6000, 9, false));
    const std::uint32_t stale_generation = identity.generation;
    identity.invalidate();
    assert(identity.reusable());
    assert(identity.bind(0x6000, 9, false));
    assert(!identity.matches_handle(stale_generation));
    assert(identity.matches_handle(identity.generation));
}

void native_serial_can_promote_from_zero_to_nonzero() {
    ObjectIdentity identity;
    assert(identity.bind(0x7000, 10, false));
    assert(identity.matches_slot(0x7000, true, false));
    identity.observe_native_serial(true);
    assert(identity.had_native_serial);
    assert(!identity.matches_slot(0x7000, true, false));
    assert(identity.matches_slot(0x7000, true, true));
}

void native_serial_promotion_never_downgrades() {
    ObjectIdentity identity;
    assert(identity.bind(0x8000, 11, true));
    identity.observe_native_serial(false);
    assert(identity.had_native_serial);
    assert(!identity.matches_slot(0x8000, true, false));
}

void invalidation_clears_shutdown_state() {
    ObjectIdentity identity;
    assert(identity.bind(0x9000, 12, true));
    identity.invalidate();
    assert(identity.address == 0);
    assert(identity.index == -1);
    assert(!identity.occupied);
    assert(!identity.had_native_serial);
    assert(identity.generation == 2);
    assert(!identity.matches_handle(1));
    assert(!identity.matches_slot(0x9000, true, true));
    assert(!identity.matches_deleted(0x9000, 12));
}

void generation_rollover_retires_identity() {
    ObjectIdentity identity;
    identity.generation = std::numeric_limits<std::uint32_t>::max();
    assert(identity.bind(0xA000, 13, false));
    identity.invalidate();
    assert(identity.generation == 0);
    assert(!identity.reusable());
    assert(!identity.bind(0xA000, 13, false));
}

void invalid_bind_does_not_mutate_identity() {
    ObjectIdentity identity;
    assert(identity.bind(0xB000, 14, false));
    assert(!identity.bind(0, 14, true));
    assert(!identity.bind(0xB000, -1, true));
    assert(identity.address == 0xB000);
    assert(identity.index == 14);
    assert(identity.occupied);
    assert(!identity.had_native_serial);
}

} // namespace

int main() {
    zero_serial_live_object_is_valid();
    nonzero_serial_mismatch_is_rejected();
    pointer_change_is_rejected();
    invalid_item_is_rejected();
    deletion_requires_exact_address_and_index();
    stale_generation_rejects_same_address_and_index_reuse();
    native_serial_can_promote_from_zero_to_nonzero();
    native_serial_promotion_never_downgrades();
    invalidation_clears_shutdown_state();
    generation_rollover_retires_identity();
    invalid_bind_does_not_mutate_identity();
    std::cout << "bridge ObjectIdentity tests passed\n";
    return 0;
}
