//! Gameplay touch controls: each finger keeps the control it pressed until it lifts.

use std::time::Duration;

use bevy::{
    ecs::{
        message::{MessageCursor, Messages},
        system::SystemParam,
    },
    input::touch::{TouchInput, TouchPhase, Touches},
    prelude::{Local, Query, Real, Res, ResMut, Time, With},
    window::{PrimaryWindow, Window},
};
use semantic_input::{TouchContact, TouchControlRegion, TouchControlState, touch};

use crate::{camera::freeform_pick::FreeformPickPoint, semantic_controls::SemanticTouchTargets};
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};

mod hotbar;
pub(crate) mod world_gestures;
use world_gestures::{WorldTarget, WorldTouches};

/// Look strength per viewport fraction dragged, wider across for a landscape screen.
/// Provisional until measured against the native touch look curve.
const LOOK_GAIN: [f32; 2] = [4.0, 2.0];

/// One frame of touch events applied to the captured fingers.
#[derive(Debug, Default, PartialEq)]
struct TouchFrame {
    /// Lifted contacts' last samples, one per id.
    lifted: Vec<TouchContact>,
    /// Controls a finger newly captured, even if it lifted again in the same frame.
    pressed: Vec<u16>,
    /// Mod buttons whose finger lifted inside them, in completion order.
    mod_taps: Vec<u16>,
    /// Fingers cancelled this frame, whose ids may already carry a new press.
    cancelled: Vec<u64>,
}

/// Dropdown choices retain their contact for pressed feedback until a completed tap.
fn utility_choice(hit_id: u16) -> bool {
    matches!(
        hit_id,
        touch::EMOTE | touch::DEBUG_OVERLAY | touch::PLAYER_LIST
    )
}

/// Mod buttons, like dropdown choices, hold their finger for pressed art and complete on release;
/// they never reach the gameplay router.
fn completes_on_release(hit_id: u16) -> bool {
    utility_choice(hit_id) || touch::mod_button_slot(hit_id).is_some()
}

/// Cancels fingers held on mod buttons, so a lift after the buttons change cannot complete a
/// tap on a different button.
fn cancel_mod_button_contacts(state: &mut TouchControlState) {
    for contact in state.sample() {
        if contact
            .hit_id
            .is_some_and(|id| touch::mod_button_slot(id).is_some())
        {
            state.release(contact.contact_id);
        }
    }
}

/// Applies touch events in arrival order, so an id Android reuses after a lift starts a fresh
/// contact. A press on a screen-opening control stops and returns that control.
fn apply_touch_events(
    state: &mut TouchControlState,
    events: impl IntoIterator<Item = (u64, TouchPhase, [f32; 2])>,
    region: impl Fn([f32; 2]) -> Option<TouchControlRegion>,
) -> Result<TouchFrame, u16> {
    let mut frame = TouchFrame::default();
    for (id, phase, position) in events {
        match phase {
            TouchPhase::Started => {
                let region = region(position);
                if let Some(hit_id) = region.map(|region| region.hit_id).filter(|hit_id| {
                    matches!(
                        *hit_id,
                        touch::INVENTORY
                            | touch::MENU
                            | touch::CHAT
                            | touch::UTILITIES
                            | touch::DISMISS_UTILITIES
                    )
                }) {
                    return Err(hit_id);
                }
                if state.begin(id, position, 0, region)
                    && let Some(region) = region
                    && !completes_on_release(region.hit_id)
                {
                    frame.pressed.push(region.hit_id);
                }
            }
            TouchPhase::Moved => {
                state.move_to(id, position, 0);
            }
            TouchPhase::Ended => {
                state.move_to(id, position, 0);
                if let Some(sample) = state.end(id) {
                    if let Some(hit_id) = sample.hit_id.filter(|id| utility_choice(*id)) {
                        if region(position).map(|hit| hit.hit_id) == Some(hit_id) {
                            return Err(hit_id);
                        }
                        continue;
                    }
                    if let Some(hit_id) = sample
                        .hit_id
                        .filter(|id| touch::mod_button_slot(*id).is_some())
                    {
                        if region(position).map(|hit| hit.hit_id) == Some(hit_id) {
                            frame.mod_taps.push(hit_id);
                        }
                        continue;
                    }
                    // A reused id may lift twice in one frame; a frame carries each id once.
                    frame
                        .lifted
                        .retain(|earlier: &TouchContact| earlier.contact_id != id);
                    frame.lifted.push(sample);
                }
            }
            TouchPhase::Canceled => {
                state.release(id);
                frame.cancelled.push(id);
            }
        }
    }
    Ok(frame)
}

/// Turns actual button-down events into one held action for the normal crouch path.
#[derive(Default)]
struct TouchCrouch {
    session: Option<u64>,
    held: bool,
}

impl TouchCrouch {
    fn sample(
        &mut self,
        session: Option<u64>,
        presses: &[u16],
    ) -> Option<semantic_input::ActionPhase> {
        if self.session != session {
            self.held = false;
            self.session = session;
        }
        session?;
        let was_held = self.held;
        for &button in presses {
            if button == touch::SNEAK {
                self.held = !self.held;
            }
        }
        Some(semantic_input::ActionPhase {
            pressed: !was_held && self.held,
            held: self.held,
            released: was_held && !self.held,
        })
    }
}

/// What world touches read and publish.
#[derive(SystemParam)]
pub(crate) struct WorldTouchContext<'w, 's> {
    touches: Local<'s, WorldTouches>,
    crouch: Local<'s, TouchCrouch>,
    settings: Option<Res<'w, client_state::RuntimeSettings>>,
    physics: Option<Res<'w, client_interaction::movement::LocalPhysicsController>>,
    hotbar: Local<'s, Option<hotbar::Hold>>,
    locomotion: Option<Res<'w, client_interaction::movement::LocomotionState>>,
    melee: Option<Res<'w, crate::melee::MeleeTarget>>,
    time: Option<Res<'w, Time<Real>>>,
    point: Option<ResMut<'w, FreeformPickPoint>>,
}

impl WorldTouchContext<'_, '_> {
    /// Forgets the world fingers and their pick when gameplay loses input.
    fn forget(&mut self) {
        self.touches.clear();
        self.publish_point(None);
    }

    fn publish_point(&mut self, point: Option<[f32; 2]>) {
        if let Some(published) = self.point.as_mut() {
            published.0 = point;
        }
    }

    /// What the previous frame's ray found, which a finger still on it points at.
    fn target(&self) -> WorldTarget {
        use gameplay::melee::Crosshair;
        match self.melee.as_ref().and_then(|melee| melee.crosshair) {
            Some(Crosshair::Actor(_)) => WorldTarget::Actor,
            Some(Crosshair::Block) => WorldTarget::Block,
            Some(Crosshair::Miss) | None => WorldTarget::Nothing,
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "UI, menu and player authority are borrowed separately."
)]
pub(crate) fn drive_gameplay_touch_targets(
    mut touches: ResMut<Touches>,
    touch_input: Option<Res<Messages<TouchInput>>>,
    claimed: Option<Res<super::touch_pointer::UiTouchStarts>>,
    mut touch_cursor: Local<MessageCursor<TouchInput>>,
    mut ui: ResMut<UiRuntimeResource>,
    mut targets: ResMut<SemanticTouchTargets>,
    player: Option<ResMut<client_state::PlayerRuntime>>,
    mut menu: Option<ResMut<MenuRuntime>>,
    presentation: Option<ResMut<UiPresentationResource>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut state: Local<TouchControlState>,
    mut mod_button_epoch: Local<u64>,
    world: Option<Res<crate::runtime::world::ClientWorld>>,
    mut world_touches: WorldTouchContext,
) {
    targets.release_all();
    // Every event is consumed each frame, so none replays once gameplay regains input.
    let events: Vec<_> = touch_input
        .as_deref()
        .map(|messages| touch_cursor.read(messages).cloned().collect())
        .unwrap_or_default();
    let Some(mut presentation) = presentation.filter(|view| view.touch_controls_enabled()) else {
        state.clear();
        world_touches.forget();
        *world_touches.crouch = TouchCrouch::default();
        *world_touches.hotbar = None;
        return;
    };
    let gameplay = match (player.as_deref(), windows.single()) {
        (Some(player), Ok(window)) => (window.focused
            && !ui.ui_focused(player)
            && !menu.as_deref().is_some_and(MenuRuntime::is_visible))
        .then_some(window),
        _ => None,
    };
    let (Some(window), Some(mut player)) = (gameplay, player) else {
        state.clear();
        world_touches.forget();
        *world_touches.crouch = TouchCrouch::default();
        *world_touches.hotbar = None;
        presentation.set_touch_drop_progress(None);
        presentation.set_touch_button_latches(false, false);
        presentation.set_touch_contacts(Vec::new());
        presentation.close_touch_utilities();
        return;
    };
    // Panels and modals over the world own touches, so mod buttons beneath them never fire.
    let mod_buttons_covered = client_shell::screen_policy::absorbs_input(
        &player,
        Some(&ui),
        menu.as_deref(),
        Some(&presentation),
    );
    if *mod_button_epoch != presentation.mod_touch_epoch() {
        *mod_button_epoch = presentation.mod_touch_epoch();
        cancel_mod_button_contacts(&mut state);
    }
    let size = [window.width().max(1.0), window.height().max(1.0)];
    let events = events
        .iter()
        .filter(|event| {
            event.phase != TouchPhase::Started
                || !claimed
                    .as_ref()
                    .is_some_and(|claimed| claimed.0.contains(&event.id))
        })
        .map(|event| {
            let position = [
                (event.position.x / size[0]).clamp(0.0, 1.0),
                (event.position.y / size[1]).clamp(0.0, 1.0),
            ];
            (event.id, event.phase, position)
        });
    let TouchFrame {
        mut lifted,
        pressed,
        mod_taps,
        cancelled,
    } = match apply_touch_events(&mut state, events.clone(), |position| {
        presentation.gameplay_touch_region(position, size)
    }) {
        Ok(frame) => frame,
        Err(hit_id) => {
            match hit_id {
                touch::INVENTORY => {
                    let authority = world
                        .as_deref()
                        .and_then(|world| world.stream.as_ref())
                        .map(|stream| stream.authority());
                    let _ = ui
                        .toggle_inventory(&mut player, authority.map(|world| world.inventory_ui()));
                }
                touch::CHAT => {
                    ui.open_chat(&mut player);
                }
                touch::UTILITIES => presentation.toggle_touch_utilities(),
                touch::DEBUG_OVERLAY => {
                    presentation.request_touch_debug_toggle();
                    presentation.close_touch_utilities();
                }
                touch::PLAYER_LIST => {
                    ui.toggle_touch_player_list();
                    presentation.close_touch_utilities();
                }
                touch::DISMISS_UTILITIES => presentation.close_touch_utilities(),
                touch::EMOTE => {
                    ui.emotes_mut().open();
                    presentation.close_touch_utilities();
                }
                _ => {
                    if let Some(menu) = menu.as_mut() {
                        menu.open_pause();
                    }
                }
            }
            // The opened screen must not read this frame's presses as its own taps.
            let started: Vec<_> = touches
                .iter_just_pressed()
                .map(|touch| touch.id())
                .collect();
            for id in started {
                touches.clear_just_pressed(id);
            }
            state.clear();
            world_touches.forget();
            *world_touches.crouch = TouchCrouch::default();
            *world_touches.hotbar = None;
            presentation.set_touch_drop_progress(None);
            presentation.set_touch_button_latches(false, false);
            presentation.set_touch_contacts(Vec::new());
            return;
        }
    };
    let now = world_touches
        .time
        .as_ref()
        .map_or(Duration::ZERO, |time| time.elapsed());
    let ledger = ui.inventory_ledger(&player);
    let session = ui.session_id();
    let hold = &mut *world_touches.hotbar;
    let mut progress = None;
    if mod_buttons_covered {
        *hold = None;
    } else {
        for (id, phase, position) in events {
            let owns = hold.as_ref().is_some_and(|active| active.owns(id));
            if phase != TouchPhase::Started && !owns {
                continue;
            }
            let slot = || {
                presentation
                    .gameplay_touch_region(position, size)
                    .map(|region| region.hit_id)
                    .filter(|id| (touch::HOTBAR_1..=touch::HOTBAR_9).contains(id))
                    .map(|id| (id - touch::HOTBAR_1) as u8)
            };
            match phase {
                TouchPhase::Started => {
                    if let Some(slot) = slot() {
                        *hold = hotbar::Hold::begin(
                            id,
                            slot,
                            ledger.displayed_stack(slot),
                            session,
                            now,
                        );
                    } else if owns {
                        *hold = None;
                    }
                }
                TouchPhase::Moved if slot() == hold.as_ref().map(|active| active.slot()) => {}
                _ => *hold = None,
            }
        }
        if let Some(active) = hold.as_ref() {
            let slot = active.slot();
            match active.progress(ledger.displayed_stack(slot), session, now) {
                Some(1.0) => {
                    if player.selected_hotbar_slot() == Some(slot) {
                        targets.hotbar_stack_drop = Some(slot);
                    }
                    *hold = None;
                }
                Some(fraction) => progress = Some((slot, fraction)),
                None => *hold = None,
            }
        }
    }
    presentation.set_touch_drop_progress(progress);
    let toggle_crouch = !mod_buttons_covered
        && world_touches.settings.as_ref().is_some_and(|settings| {
            settings
                .user_settings_update()
                .1
                .gameplay
                .touch_toggle_sneak
        })
        && world_touches.physics.as_ref().is_some_and(|physics| {
            physics.is_active()
                && !matches!(
                    physics.mode(),
                    sim::MovementMode::Flying | sim::MovementMode::Riding
                )
        })
        && !player
            .facts
            .input_locks()
            .blocks(protocol::ClientInputLock::Sneak)
        && !world
            .as_ref()
            .is_some_and(|world| world.dimension_transfer.active() || world.respawn.input_held());
    targets.touch_crouch = world_touches
        .crouch
        .sample(toggle_crouch.then_some(session), &pressed);
    for hit_id in pressed {
        targets.press(hit_id);
    }
    if mod_buttons_covered {
        cancel_mod_button_contacts(&mut state);
    } else {
        for hit_id in mod_taps {
            presentation.complete_mod_touch_tap(hit_id);
        }
    }
    let mut held = state.sample();
    if presentation.touch_control_mode().interacts_by_touch() {
        let now = world_touches
            .time
            .as_ref()
            .map_or(Duration::ZERO, |time| time.elapsed());
        let target = world_touches.target();
        for id in cancelled {
            world_touches.touches.cancel(id);
        }
        let food = world
            .as_ref()
            .and_then(|world| world.stream.as_ref())
            .and_then(|stream| {
                let item = player.selected_stack()?.network_id;
                let profile = stream.authority().item_use_profile(item);
                if profile.consumption != assets::item_use::ItemConsumption::Eat {
                    return None;
                }
                Some(world_gestures::Food {
                    slot: player.selected_hotbar_slot()?,
                    item,
                    ready: client_interaction::item_use::selection::needs_met(
                        &player,
                        stream,
                        &ui,
                        profile.requirement,
                    ),
                })
            });
        let frame = world_touches
            .touches
            .apply(&mut held, &mut lifted, now, size, target, food);
        targets.food_hold = frame.food_hold;
        for hit_id in frame.pressed {
            targets.press(hit_id);
        }
        for pulse in frame.pulses {
            targets.pulse(pulse);
        }
        world_touches.publish_point(frame.point);
    } else {
        world_touches.forget();
    }
    let (sprint, sneak) = world_touches
        .locomotion
        .as_ref()
        .map_or((false, false), |state| state.touch_button_latches());
    presentation.set_touch_button_latches(
        sprint,
        targets.touch_crouch.map_or(sneak, |phase| phase.held),
    );
    presentation.set_touch_contacts(held.clone());
    let look_scaled = |sample: TouchContact| {
        if matches!(sample.hit_id, Some(touch::LOOK_SURFACE | touch::ATTACK)) {
            TouchContact {
                delta: [
                    sample.delta[0] * LOOK_GAIN[0],
                    sample.delta[1] * LOOK_GAIN[1],
                ],
                ..sample
            }
        } else {
            sample
        }
    };
    for sample in held
        .iter()
        .filter(|sample| !sample.hit_id.is_some_and(completes_on_release))
        .cloned()
        .map(look_scaled)
    {
        targets.set_sample(&sample);
    }
    // A lifted contact whose id already carries a new press routes as that press instead.
    for sample in lifted.into_iter().map(look_scaled) {
        if !held
            .iter()
            .any(|other| other.contact_id == sample.contact_id)
        {
            targets.pulse(sample);
        }
    }
}

#[cfg(test)]
mod tests;
