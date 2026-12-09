use super::*;
use semantic_input::TouchBounds;

#[test]
fn touch_crouch_tap_keeps_the_camera_and_server_stance_low_until_the_next_tap() {
    use crate::runtime::world::{TestFloor, test_movement_frame};
    use gameplay::movement::{
        LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
        LocomotionState, MovementSource, MovementTicker,
    };
    let mut contacts = TouchControlState::default();
    let mut crouch = TouchCrouch::default();
    let mut physics = LocalPhysicsController::default();
    let spawn = [0.0, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0];
    physics.reanchor_network_position(spawn, 100, true);
    let (epoch, _) = tokio::sync::watch::channel(Default::default());
    let mut ticker = MovementTicker::with_epoch_publisher(epoch);
    ticker.reset(7, 100, spawn);
    ticker.set_source(MovementSource::Physics);
    let standing_eye = physics.render_eye_position().unwrap()[1];
    let mut locomotion = LocomotionState::default();
    let mut effects = LocalMovementEffectTimeline::default();
    let mut speed = LocalMovementSpeedAuthority::default();
    for (event, expected) in [
        (Some(TouchPhase::Started), true),
        (Some(TouchPhase::Moved), true),
        (Some(TouchPhase::Ended), true),
        (None, true),
        (None, true),
        (Some(TouchPhase::Started), false),
        (Some(TouchPhase::Ended), false),
        (None, false),
    ] {
        let captured = apply_touch_events(
            &mut contacts,
            event.into_iter().map(|phase| (10, phase, [0.9379, 0.839])),
            |at| {
                stick(at).map(|region| TouchControlRegion {
                    hit_id: touch::SNEAK,
                    ..region
                })
            },
        )
        .unwrap();
        let mut frame = test_movement_frame();
        frame.delta = Duration::from_millis(50);
        frame.input_mode = if event.is_some() {
            protocol::PlayerInputMode::Touch
        } else {
            protocol::PlayerInputMode::Mouse
        };
        frame.sneak = crouch.sample(Some(7), &captured.pressed).unwrap();
        assert_eq!(frame.sneak.held, expected);
        assert!(locomotion.advance(
            frame,
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &TestFloor
        ));
        assert_eq!(physics.latest_sneak_sprint().unwrap().0, expected);
        let flags = ticker.pending_snapshots().pop().unwrap().flags.bits();
        assert_eq!(
            flags & protocol::PlayerInputFlags::SNEAKING.bits() != 0,
            expected
        );
        if event.is_none() && expected {
            assert!(physics.render_eye_position().unwrap()[1] < standing_eye - 0.1);
        }
    }
    assert!(crouch.sample(Some(7), &[touch::SNEAK]).unwrap().held);
    assert!(crouch.sample(None, &[]).is_none());
    assert!(!crouch.sample(Some(8), &[]).unwrap().held);
}

/// Delivers actual Bevy touch messages to the HUD drawn with the Duo's saved layout.
#[test]
fn touch_crouch_survives_lift_in_the_gameplay_input_system() {
    use bevy::input::touch::touch_screen_input_system;
    use bevy::prelude::{App, DetectChanges, PreUpdate, Update, Vec2};
    use client_interaction::movement::LocalPhysicsController;
    use client_state::{PlayerRuntime, RuntimeSettings};
    use client_ui::test_support::pack_harness;
    let Some(mut view) = pack_harness::engine_presentation() else {
        return;
    };
    let runtime = pack_harness::menu_runtime();
    let player = PlayerRuntime(player_state::PlayerState::new(1));
    let mut options = launcher::menu::settings_options::SettingsOptions::default();
    let mut layout = launcher::menu::settings_options::touch_layout::TouchLayout::default();
    layout.set_scaled("sneak", [0.9379, 0.839], 0.819);
    layout.set_scaled("jump", [0.9378, 0.7122], 0.817);
    options.set_touch_layout(layout);
    view.set_chat_settings_snapshot((std::sync::Arc::new(options), None));
    view.enable_touch_controls(true);
    let size = [678, 466];
    view.build(&player, &runtime, 0, size, ui::DpiScale::new(1.0).unwrap())
        .unwrap();
    let size_f = size.map(|v| v as f32);
    let center = [0.9379, 0.839];
    assert_eq!(
        view.gameplay_touch_region(center, size_f)
            .map(|hit| hit.hit_id),
        Some(touch::SNEAK)
    );
    let mut settings = RuntimeSettings::default();
    let mut user = settings.user_settings_update().1.clone();
    user.gameplay.touch_toggle_sneak = true;
    settings.replace_user_settings(user);
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0], 100, true);
    let mut app = App::new();
    app.init_resource::<Touches>()
        .init_resource::<SemanticTouchTargets>()
        .add_message::<TouchInput>()
        .insert_resource(player)
        .insert_resource(settings)
        .insert_resource(physics)
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(UiPresentationResource(view))
        .add_systems(PreUpdate, touch_screen_input_system)
        .add_systems(Update, drive_gameplay_touch_targets);
    let window = app
        .world_mut()
        .spawn((
            Window {
                resolution: (size[0], size[1]).into(),
                focused: true,
                ..Default::default()
            },
            PrimaryWindow,
        ))
        .id();
    for (phase, held) in [
        (Some(TouchPhase::Started), true),
        (Some(TouchPhase::Ended), true),
        (None, true),
        (None, true),
        (Some(TouchPhase::Started), false),
        (Some(TouchPhase::Ended), false),
        (None, false),
    ] {
        if let Some(phase) = phase {
            app.world_mut().write_message(TouchInput {
                phase,
                id: 42,
                force: None,
                window,
                position: Vec2::new(center[0] * size_f[0], center[1] * size_f[1]),
            });
        }
        let feedback_tick = |app: &App| {
            app.world()
                .resource_ref::<UiPresentationResource>()
                .last_changed()
        };
        let before = feedback_tick(&app);
        app.update();
        assert_eq!(
            feedback_tick(&app) != before,
            phase.is_some(),
            "a press or release changes the HUD, an idle finger-free frame reuses it"
        );
        assert_eq!(
            app.world()
                .resource::<SemanticTouchTargets>()
                .touch_crouch
                .map(|p| p.held),
            Some(held)
        );
    }
}

fn stick(_: [f32; 2]) -> Option<TouchControlRegion> {
    Some(TouchControlRegion {
        hit_id: touch::JOYSTICK,
        bounds: TouchBounds {
            min: [0.0; 2],
            max: [1.0; 2],
        },
    })
}

/// A cancellation is reported even when the id presses again in the same frame.
#[test]
fn a_cancelled_id_that_presses_again_is_reported() {
    let mut state = TouchControlState::default();
    let at = [0.5, 0.5];
    apply_touch_events(&mut state, [(3, TouchPhase::Started, at)], stick).unwrap();
    let frame = apply_touch_events(
        &mut state,
        [(3, TouchPhase::Canceled, at), (3, TouchPhase::Started, at)],
        stick,
    )
    .unwrap();
    assert_eq!(frame.cancelled, [3]);
    assert_eq!(state.sample().len(), 1);
}

/// Android may end a finger and reuse its id for a new press before the next update.
#[test]
fn a_reused_touch_id_keeps_its_new_contact() {
    let mut state = TouchControlState::default();
    let at = [0.5, 0.5];
    apply_touch_events(&mut state, [(3, TouchPhase::Started, at)], stick).unwrap();
    let lifted = apply_touch_events(
        &mut state,
        [(3, TouchPhase::Ended, at), (3, TouchPhase::Started, at)],
        stick,
    )
    .unwrap()
    .lifted;
    assert_eq!(lifted.len(), 1);
    let held = state.sample();
    assert_eq!(held.len(), 1);
    assert_eq!(
        (held[0].contact_id, held[0].hit_id),
        (3, Some(touch::JOYSTICK))
    );
}

/// A reused id that lifts twice in one frame yields one sample, so the routed frame stays
/// valid and other fingers keep moving the player.
#[test]
fn a_reused_id_lifting_twice_still_routes_other_fingers() {
    use semantic_input::{DeviceFrame, SemanticInputRouter};

    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.5 {
            (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
        } else {
            (touch::JUMP, [0.5, 0.0], [1.0, 1.0])
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
        })
    };
    let jump = [0.75, 0.5];
    let mut state = TouchControlState::default();
    apply_touch_events(
        &mut state,
        [
            (9, TouchPhase::Started, [0.25, 0.5]),
            (3, TouchPhase::Started, jump),
        ],
        controls,
    )
    .unwrap();
    let lifted = apply_touch_events(
        &mut state,
        [
            (3, TouchPhase::Ended, jump),
            (3, TouchPhase::Started, jump),
            (3, TouchPhase::Ended, jump),
            (9, TouchPhase::Moved, [0.25, 0.0]),
        ],
        controls,
    )
    .unwrap()
    .lifted;
    assert_eq!(lifted.len(), 1);
    let mut touches = state.sample();
    touches.extend(lifted);
    // Production stamps activity before routing; the router rejects sequence zero.
    for (sequence, touch) in touches.iter_mut().enumerate() {
        touch.activity_sequence = sequence as u64 + 1;
    }
    let mut router = SemanticInputRouter::default();
    router
        .route(DeviceFrame {
            touches,
            ..DeviceFrame::default()
        })
        .unwrap();
    assert!(router.finalize().unwrap().movement[1] > 0.0);
}

/// A Use tap that starts and lifts within one frame still reports its press, which opens a
/// held book.
#[test]
fn a_tap_within_one_frame_reports_its_press() {
    let mut state = TouchControlState::default();
    let use_button = |_| {
        Some(TouchControlRegion {
            hit_id: touch::USE,
            bounds: TouchBounds {
                min: [0.0; 2],
                max: [1.0; 2],
            },
        })
    };
    let frame = apply_touch_events(
        &mut state,
        [
            (4, TouchPhase::Started, [0.5; 2]),
            (4, TouchPhase::Ended, [0.5; 2]),
        ],
        use_button,
    )
    .unwrap();
    assert_eq!(frame.pressed, [touch::USE]);
    assert_eq!(frame.lifted.len(), 1);
    let mut targets = SemanticTouchTargets::default();
    targets.press(touch::USE);
    assert!(targets.pressed(touch::USE) && !targets.pressed(touch::ATTACK));
    targets.release_all();
    assert!(!targets.pressed(touch::USE));
}

/// Screen-opening touches stop processing before a later contact can drive gameplay.
#[test]
fn screen_controls_open_instead_of_capturing() {
    for hit_id in [
        touch::MENU,
        touch::INVENTORY,
        touch::CHAT,
        touch::UTILITIES,
        touch::DISMISS_UTILITIES,
    ] {
        let mut state = TouchControlState::default();
        let screen = |_| {
            Some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds {
                    min: [0.0; 2],
                    max: [1.0; 2],
                },
            })
        };
        assert_eq!(
            apply_touch_events(
                &mut state,
                [
                    (1, TouchPhase::Started, [0.5; 2]),
                    (2, TouchPhase::Started, [0.8; 2]),
                ],
                screen
            ),
            Err(hit_id)
        );
        assert!(state.sample().is_empty());
    }
}

#[test]
fn utility_choices_hold_until_release_and_cancel_outside_or_on_focus_loss() {
    for hit_id in [touch::EMOTE, touch::DEBUG_OVERLAY, touch::PLAYER_LIST] {
        let region = |position: [f32; 2]| {
            (position[0] < 0.5).then_some(TouchControlRegion {
                hit_id,
                bounds: TouchBounds {
                    min: [0.; 2],
                    max: [0.5, 1.],
                },
            })
        };
        let mut state = TouchControlState::default();
        let at = [0.25, 0.5];
        let frame = apply_touch_events(&mut state, [(1, TouchPhase::Started, at)], region).unwrap();
        assert!(frame.pressed.is_empty());
        assert_eq!(state.sample()[0].hit_id, Some(hit_id));
        assert_eq!(
            apply_touch_events(&mut state, [(1, TouchPhase::Ended, at)], region),
            Err(hit_id)
        );
        assert!(
            apply_touch_events(&mut state, [(1, TouchPhase::Ended, at)], region)
                .unwrap()
                .lifted
                .is_empty()
        );
        for phase in [TouchPhase::Ended, TouchPhase::Canceled] {
            apply_touch_events(&mut state, [(1, TouchPhase::Started, at)], region).unwrap();
            assert!(
                apply_touch_events(&mut state, [(1, phase, [0.75, 0.5])], region)
                    .unwrap()
                    .lifted
                    .is_empty()
            );
            assert!(state.sample().is_empty());
        }
        apply_touch_events(&mut state, [(1, TouchPhase::Started, at)], region).unwrap();
        state.clear();
        assert!(
            apply_touch_events(&mut state, [(1, TouchPhase::Ended, at)], region)
                .unwrap()
                .lifted
                .is_empty()
        );
    }
}

/// A mod button completes on release inside it without interrupting other fingers, and
/// never becomes a gameplay press.
#[test]
fn mod_buttons_tap_on_release_inside_and_keep_other_fingers() {
    let button = touch::mod_button(0).unwrap();
    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.5 {
            (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
        } else if position[1] < 0.5 {
            (button, [0.5, 0.0], [1.0, 0.5])
        } else {
            return None;
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
        })
    };
    let stick = [0.25, 0.5];
    let inside = [0.75, 0.25];
    let mut state = TouchControlState::default();
    let frame = apply_touch_events(
        &mut state,
        [
            (1, TouchPhase::Started, stick),
            (2, TouchPhase::Started, inside),
        ],
        controls,
    )
    .unwrap();
    // The stick is a gameplay press; the mod button is not.
    assert_eq!(frame.pressed, [touch::JOYSTICK]);
    assert!(frame.mod_taps.is_empty());
    assert!(state.sample().iter().any(|c| c.hit_id == Some(button)));
    let frame = apply_touch_events(&mut state, [(2, TouchPhase::Ended, inside)], controls).unwrap();
    assert_eq!(frame.mod_taps, [button]);
    assert!(frame.lifted.is_empty());
    assert_eq!(state.sample().len(), 1);
    assert_eq!(state.sample()[0].hit_id, Some(touch::JOYSTICK));

    apply_touch_events(&mut state, [(3, TouchPhase::Started, inside)], controls).unwrap();
    let outside =
        apply_touch_events(&mut state, [(3, TouchPhase::Ended, [0.75, 0.75])], controls).unwrap();
    assert!(outside.mod_taps.is_empty() && outside.lifted.is_empty());
}

/// Releasing over a mod button cannot transfer a gesture from its original control.
#[test]
fn mod_buttons_do_not_take_touches_started_elsewhere() {
    let button = touch::mod_button(0).unwrap();
    let other = touch::mod_button(1).unwrap();
    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.25 {
            (touch::JOYSTICK, [0., 0.], [0.25, 1.])
        } else if position[0] < 0.5 {
            (other, [0.25, 0.], [0.5, 1.])
        } else if position[0] < 0.75 {
            return None;
        } else {
            (button, [0.75, 0.], [1., 1.])
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
        })
    };
    for start in [[0.125, 0.5], [0.375, 0.5], [0.625, 0.5]] {
        let mut state = TouchControlState::default();
        apply_touch_events(&mut state, [(1, TouchPhase::Started, start)], controls).unwrap();
        let frame = apply_touch_events(
            &mut state,
            [
                (1, TouchPhase::Moved, [0.875, 0.5]),
                (1, TouchPhase::Ended, [0.875, 0.5]),
            ],
            controls,
        )
        .unwrap();
        assert!(frame.mod_taps.is_empty());
    }
}

/// A finger held on a mod button is cancelled when the buttons change, while other fingers
/// keep their controls.
#[test]
fn changed_mod_buttons_cancel_their_held_fingers() {
    let button = touch::mod_button(0).unwrap();
    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.5 {
            (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
        } else {
            (button, [0.5, 0.0], [1.0, 1.0])
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
        })
    };
    let inside = [0.75, 0.5];
    let mut state = TouchControlState::default();
    apply_touch_events(
        &mut state,
        [
            (1, TouchPhase::Started, [0.25, 0.5]),
            (2, TouchPhase::Started, inside),
        ],
        controls,
    )
    .unwrap();
    cancel_mod_button_contacts(&mut state);
    let held = state.sample();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].hit_id, Some(touch::JOYSTICK));
    let lifted =
        apply_touch_events(&mut state, [(2, TouchPhase::Ended, inside)], controls).unwrap();
    assert!(lifted.mod_taps.is_empty());
}
