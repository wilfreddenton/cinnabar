//! Touch auto-jump uses the ordinary jump input after walking into a reachable ledge.

use sim::{Aabb, CollisionWorld, MovementInput, PlayerState, Vec3};

/// Whether the moving footprint enters the solid on both horizontal axes at the same time.
/// Touching a parallel wall is outside the path. A diagonal path can clip just a corner.
fn crosses_footprint(body: Aabb, travel: Vec3, solid: Aabb) -> bool {
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    let tolerance = f64::from(sim::FACE_CONTACT_TOLERANCE);
    for (low, high, near, far, delta) in [
        (body.min.x, body.max.x, solid.min.x, solid.max.x, travel.x),
        (body.min.z, body.max.z, solid.min.z, solid.max.z, travel.z),
    ] {
        if delta.abs() <= tolerance {
            if high <= near + tolerance || low >= far - tolerance {
                return false;
            }
        } else {
            let a = (near + tolerance - high) / delta;
            let b = (far - tolerance - low) / delta;
            enter = enter.max(a.min(b));
            leave = leave.min(a.max(b));
        }
    }
    enter < leave
}

/// Looks ahead from the player's full footprint along the direction of the joystick.
pub(super) fn approaching_ledge(
    state: &PlayerState,
    input: &MovementInput,
    world: &impl CollisionWorld,
) -> bool {
    if !state.on_ground || state.jump_delay != 0 {
        return false;
    }
    let (sin, cos) = input.yaw_degrees.to_radians().sin_cos();
    let x = input.strafe * cos - input.forward * sin;
    let z = input.strafe * sin + input.forward * cos;
    let length = x.hypot(z);
    if length <= f64::EPSILON {
        return false;
    }
    // Give a walking player a few ticks of lead. Short stick deflections keep a short lead.
    let distance = (0.45 * length.min(1.0)) / length;
    let travel = Vec3::new(x * distance, 0.0, z * distance);
    let body = Aabb::player_at(state.position);
    let path = body.swept(travel);
    // A ceiling can clip the top of the jump and still leave room to stand on the ledge.
    let headroom = path.translated(Vec3::new(0.0, 1.0, 0.0));
    let Ok(solids) = world.collision_boxes(Aabb::new(path.min, headroom.max)) else {
        return false;
    };
    let mut ledge = false;
    for solid in solids.value {
        if !crosses_footprint(body, travel, solid) {
            continue;
        }
        // A grounded network position may be a fraction below the landing face.
        if solid.intersects(headroom)
            && solid.max.y - headroom.min.y > f64::from(sim::FACE_CONTACT_TOLERANCE)
        {
            return false;
        }
        ledge |= solid.intersects(path) && solid.max.y - state.position.y > sim::STEP_HEIGHT;
    }
    ledge
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Terrain(Vec<Aabb>);
    impl CollisionWorld for Terrain {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<sim::CollisionQuery<Vec<Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(
                self.0
                    .iter()
                    .copied()
                    .filter(|solid| solid.intersects(query))
                    .collect(),
            ))
        }
    }

    #[test]
    fn touch_auto_jump_anticipates_glancing_and_corner_approaches() {
        let step = Terrain(vec![Aabb::new(
            Vec3::new(1., 0., 1.),
            Vec3::new(2., 1., 2.),
        )]);
        let mut state = PlayerState::new(Vec3::ZERO);
        state.on_ground = true;
        for (x, z, strafe, forward, expected) in [
            (1.3, 0.45, 0., 1., true),    // straight, before impact
            (1.1, 0.65, 1., 0.3, true),   // shallow approach
            (0.55, 0.55, 1., 1., true),   // diagonal corner
            (1.1, 0.70, 1., 0., false),   // parallel along a face
            (0.55, 0.55, -1., 1., false), // passing the corner
            (1.1, 0.65, 0., -1., false),  // backing away
        ] {
            state.position = Vec3::new(x, 0., z);
            assert_eq!(
                approaching_ledge(
                    &state,
                    &MovementInput {
                        strafe,
                        forward,
                        ..Default::default()
                    },
                    &step
                ),
                expected,
                "at {x},{z} towards {strafe},{forward}"
            );
        }
    }

    #[test]
    fn touch_auto_jump_matches_a_manual_jump_under_a_low_ceiling_and_obeys_jump_permission() {
        use crate::movement::{LocalPhysicsController, PhysicsSampleContext};
        let ledge = Terrain(vec![
            Aabb::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::new(8.0, 1.0, 32.0)),
            Aabb::new(Vec3::new(-8.0, 1.0, 1.0), Vec3::new(8.0, 2.0, 32.0)),
            // Two blocks of standing room above the ledge.
            Aabb::new(Vec3::new(-8.0, 4.0, -8.0), Vec3::new(8.0, 5.0, 32.0)),
        ]);
        for (manual, enabled, locked, climbs) in [
            (true, false, false, true),
            (false, true, false, true),
            (false, false, false, false),
            (false, true, true, false),
        ] {
            let mut physics = LocalPhysicsController::default();
            physics.reanchor_network_position(
                [0.0, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0],
                100,
                true,
            );
            let mut jumps = 0;
            for tick in 0..40 {
                let context = PhysicsSampleContext {
                    touch_auto_jump: enabled,
                    input_mode: protocol::PlayerInputMode::Touch,
                    input_locks: protocol::ClientInputLocks::from_bits(if locked {
                        protocol::ClientInputLock::Jump as u32
                    } else {
                        0
                    }),
                    ..Default::default()
                };
                let result = physics.advance_with_context(
                    std::time::Duration::from_millis(50),
                    MovementInput {
                        forward: 1.0,
                        jumping: manual && tick == 10,
                        ..Default::default()
                    },
                    context,
                    &ledge,
                );
                for sample in result.samples {
                    if sample.processed.jump_initiated {
                        jumps += 1;
                        assert!(sample.jumping);
                    }
                }
            }
            let state = physics.state().unwrap();
            assert_eq!(
                jumps,
                usize::from(climbs),
                "manual={manual}, auto={enabled}, locked={locked}: {state:?}"
            );
            assert_eq!(
                state.position.y > 1.9 && state.position.z > 1.0,
                climbs,
                "{state:?}"
            );
        }
    }

    #[test]
    fn touch_auto_jump_needs_a_grounded_player_walking_into_a_reachable_ledge() {
        let mut state = PlayerState::new(Vec3::ZERO);
        state.on_ground = true;
        state.collisions.z = true;
        state.requested_movement.z = 0.12;
        let forward = MovementInput {
            forward: 1.0,
            ..Default::default()
        };
        let step = |height| Aabb::new(Vec3::new(-1.0, 0.0, 0.31), Vec3::new(1.0, height, 1.31));
        let ceiling = Aabb::new(Vec3::new(-1.0, 2.5, -1.0), Vec3::new(1.0, 3.5, 2.0));
        for (solids, jump) in [
            (vec![step(1.0)], true),
            (vec![], false),
            (vec![step(0.5)], false),
            (vec![step(1.5)], false),
            (vec![step(2.0)], false),
            (vec![step(1.0), ceiling], false),
        ] {
            assert_eq!(approaching_ledge(&state, &forward, &Terrain(solids)), jump);
        }
        let ledge = Terrain(vec![step(1.0)]);
        assert!(!approaching_ledge(
            &state,
            &MovementInput::default(),
            &ledge
        ));
        assert!(!approaching_ledge(
            &state,
            &MovementInput {
                forward: -1.0,
                ..Default::default()
            },
            &ledge
        ));
        state.on_ground = false;
        assert!(!approaching_ledge(&state, &forward, &ledge));
    }
}
