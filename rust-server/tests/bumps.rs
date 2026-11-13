use runwaymp_protocol::{CAR_BUMPS_ENABLED, DEFAULT_RULES};
use runwaymp_server::bumps::{
    BumpPlayer, BumpSolver, CAR_BUMP_COOLDOWN, CAR_BUMP_MAX_DELTA_CMPS, CAR_BUMP_SAMPLE_FRESH,
    distance3, world_position,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

fn fixture(now: Instant) -> (BumpSolver, BTreeMap<u32, BumpPlayer>) {
    let mut players = BTreeMap::new();
    players.insert(1, BumpPlayer::validated(1, [0.0; 3], now));
    players.insert(2, BumpPlayer::validated(1, [100.0, 0.0, 0.0], now));
    (
        BumpSolver::new(
            DEFAULT_RULES | CAR_BUMPS_ENABLED,
            1,
            now - Duration::from_secs(1),
        ),
        players,
    )
}

#[test]
fn solver_enforces_distance_vertical_bounds_symmetry_and_cooldown() {
    let now = Instant::now();
    let (mut solver, mut players) = fixture(now);
    players.get_mut(&2).unwrap().world = [1_000.0, 0.0, 0.0];
    assert!(solver.find_bumps(1, &mut players, now).is_empty());
    players.get_mut(&2).unwrap().world = [100.0, 0.0, 500.0];
    assert!(solver.find_bumps(1, &mut players, now).is_empty());
    players.get_mut(&2).unwrap().world = [100.0, 0.0, 0.0];
    let bumps = solver.find_bumps(1, &mut players, now);
    assert_eq!(bumps.len(), 2);
    assert_eq!(
        bumps[0].packet.delta_velocity[0],
        -bumps[1].packet.delta_velocity[0]
    );
    assert!(bumps[0].packet.delta_velocity[0].abs() <= CAR_BUMP_MAX_DELTA_CMPS);
    assert!(
        solver
            .find_bumps(
                1,
                &mut players,
                now + CAR_BUMP_COOLDOWN - Duration::from_millis(1)
            )
            .is_empty()
    );
}

#[test]
fn solver_rejects_stale_snapped_inactive_wrong_epoch_and_disabled_players() {
    let now = Instant::now();
    let (mut solver, mut players) = fixture(now);
    players.get_mut(&2).unwrap().last_seen = now - CAR_BUMP_SAMPLE_FRESH - Duration::from_millis(1);
    assert!(solver.find_bumps(1, &mut players, now).is_empty());
    players.get_mut(&2).unwrap().last_seen = now;
    players.get_mut(&2).unwrap().coherent = false;
    assert!(solver.find_bumps(1, &mut players, now).is_empty());
    players.get_mut(&2).unwrap().coherent = true;
    players.get_mut(&2).unwrap().map_epoch = 2;
    assert!(solver.find_bumps(1, &mut players, now).is_empty());
    players.get_mut(&2).unwrap().map_epoch = 1;
    solver.set_rules(DEFAULT_RULES);
    assert!(solver.find_bumps(1, &mut players, now).is_empty());
}

#[test]
fn collision_requires_server_validated_lifecycle() {
    let now = Instant::now();
    let (solver, mut players) = fixture(now);
    assert!(solver.collision_eligible(players.get(&1), 1, now));
    players.get_mut(&1).unwrap().coherent = false;
    assert!(!solver.collision_eligible(players.get(&1), 1, now));
    players.get_mut(&1).unwrap().coherent = true;
    players.get_mut(&1).unwrap().animation_flags = 1;
    assert!(!solver.collision_eligible(players.get(&1), 1, now));
    players.get_mut(&1).unwrap().animation_flags = 17;
    players.get_mut(&1).unwrap().eligible_at = now + Duration::from_secs(1);
    assert!(!solver.collision_eligible(players.get(&1), 1, now));
    players.get_mut(&1).unwrap().eligible_at = now - Duration::from_secs(1);
    assert!(!solver.collision_eligible(players.get(&1), 2, now));
}

#[test]
fn converts_split_transform_and_calculates_world_distance() {
    assert_eq!(
        world_position([10, -20, 30], [0.5, 2.25, -1.0]),
        [10.5, -17.75, 29.0]
    );
    assert_eq!(distance3([0.0; 3], [3.0, 4.0, 12.0]), 13.0);
}
