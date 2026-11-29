//! A UIKit text field owns selection, composition and clipboard actions in the focused editor.
use super::*;
use bevy::{
    ecs::system::NonSendMarker,
    input::touch::{TouchInput, TouchPhase},
    prelude::{MessageReader, Real, Resource, Time, Vec2},
    window::RawHandleWrapper,
};
use launcher::menu::MenuScreen;
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_ui_kit::UIView;
use winit::raw_window_handle::RawWindowHandle;

unsafe extern "C" {
    fn cinnabar_layout_edit(
        view: *mut UIView,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        size: f64,
        kern: f64,
        menu_font: bool,
        digits: bool,
        chat: bool,
    );
    fn cinnabar_end_edit();
    fn cinnabar_present_edit_menu(x: f64, y: f64);
    fn cinnabar_set_edit(text: &NSString, start: usize, end: usize);
    fn cinnabar_read_edit(start: *mut usize, end: *mut usize, submit: *mut bool) -> *mut NSString;
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Field {
    Menu(MenuScreen, MenuField),
    Chat,
}

impl Field {
    fn focused(
        menu: &MenuRuntime,
        runtime: &UiRuntimeResource,
        ui: &UiPresentationRuntime,
    ) -> Option<Self> {
        if menu.is_visible() {
            return menu
                .field
                .filter(|_| !menu.is_connecting())
                .map(|f| Self::Menu(menu.screen(), f));
        }
        (runtime.chat_focused() && !ui.chat_settings_open() && !ui.chat_link_confirmation_open())
            .then_some(Self::Chat)
    }

    fn editor<'a>(self, menu: &'a MenuRuntime, runtime: &'a UiRuntimeResource) -> &'a ChatEditor {
        match self {
            Self::Menu(_, f) => menu.editor(f),
            Self::Chat => runtime.chat_editor(),
        }
    }
}

#[derive(Default, Resource)]
pub(crate) struct NativeEditor {
    field: Option<Field>,
    value: String,
    selection: [usize; 2],
    frame: Option<([f64; 6], bool, usize)>,
}

fn selection(editor: &ChatEditor) -> [usize; 2] {
    editor
        .selection()
        .map_or([editor.cursor_byte(); 2], |r| [r.start, r.end])
}

impl NativeEditor {
    fn remember(&mut self, editor: &ChatEditor) {
        self.value.clear();
        self.value.push_str(editor.as_str());
        self.selection = selection(editor);
    }

    fn publish(&mut self, editor: &ChatEditor) {
        self.remember(editor);
        let [a, b] = self
            .selection
            .map(|byte| self.value[..byte].encode_utf16().count());
        // SAFETY: called on the UIKit thread. The field copies the NSString.
        unsafe { cinnabar_set_edit(&NSString::from_str(&self.value), a, b) };
    }
}

/// Drain UIKit before gameplay handles taps that could switch fields or dismiss the draft.
pub(crate) fn read(
    mut native: ResMut<NativeEditor>,
    mut menu: ResMut<MenuRuntime>,
    mut runtime: ResMut<UiRuntimeResource>,
    ui: Res<UiPresentationResource>,
    time: Res<Time<Real>>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    _main_thread: NonSendMarker,
) {
    let Some(field) = native.field else { return };
    let (mut start, mut end, mut submit) = (0, 0, false);
    // SAFETY: this main-thread call returns a retained snapshot with its selection offsets.
    let Some(text) =
        (unsafe { Retained::from_raw(cinnabar_read_edit(&mut start, &mut end, &mut submit)) })
    else {
        return;
    };
    if Field::focused(&menu, &runtime, &ui) != Some(field) {
        return;
    }
    let text = text.to_string();
    let mut accepted = false;
    let apply = |e: &mut ChatEditor| {
        accepted = e.set_platform_text(&text, start, end);
    };
    match field {
        Field::Menu(_, _) => menu.edit_field(apply),
        Field::Chat => runtime.mutate_chat_editor(apply),
    }
    let editor = field.editor(&menu, &runtime);
    if accepted {
        native.remember(editor);
    } else {
        native.publish(editor);
    }
    if submit {
        match field {
            Field::Menu(_, MenuField::SkinName) => {
                menu.activate(launcher::menu::MenuAction::DressingRoom(
                    launcher::dressing_room::Action::SaveRename,
                ))
            }
            Field::Menu(_, _) => {
                select_focused(&mut menu, &ui);
                menu.field = None;
            }
            Field::Chat => {
                let now = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
                client_ui::ui_runtime::interaction::dispatch_chat_ui_action(
                    &mut runtime,
                    ui::UiAction::Accept,
                    None,
                    now,
                );
                if !runtime.chat_focused()
                    && let Some(focus) = focus.as_deref_mut()
                {
                    focus.authorize_screen_return();
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn drive(
    mut events: MessageReader<TouchInput>,
    windows: Query<(Entity, &Window, &RawHandleWrapper), With<PrimaryWindow>>,
    mut ui: ResMut<UiPresentationResource>,
    runtime: Res<UiRuntimeResource>,
    mut menu: ResMut<MenuRuntime>,
    consent: Option<Res<client_state::ConsentInput>>,
    focus: Option<Res<client_state::CursorFocus>>,
    mut native: ResMut<NativeEditor>,
    mut outside: Local<Option<(u64, Vec2, Field)>>,
    _main_thread: NonSendMarker,
) {
    let window = windows.single().ok();
    let available = window
        .is_some_and(|(_, w, _)| w.focused && w.width() > 0.0 && w.height() > 0.0)
        && focus.as_ref().is_none_or(|f| f.available())
        && !consent.is_some_and(|v| v.0)
        && !ui.mod_ui().mod_panel_open()
        && !ui.mod_ui().mod_view_shown()
        && !ui.mod_ui().experience_modal_shown()
        && !runtime.server_forms().owns_input()
        && !runtime.data_driven_ui().owns_input()
        && !runtime.credits().owns_input();
    let mut field = available
        .then(|| Field::focused(&menu, &runtime, &ui))
        .flatten();
    for event in events.read() {
        let Some(f @ Field::Menu(_, _)) = field else {
            *outside = None;
            continue;
        };
        if !window.is_some_and(|(id, _, _)| id == event.window) {
            continue;
        }
        let hit = UiPoint::new(event.position.x, event.position.y)
            .ok()
            .and_then(|p| ui.hit_test_menu(p))
            .and_then(|a| a.text_field());
        match event.phase {
            TouchPhase::Started => {
                *outside = hit.is_none().then_some((event.id, event.position, f));
            }
            TouchPhase::Moved | TouchPhase::Ended | TouchPhase::Canceled => {
                if let Some((id, start, owner)) = *outside
                    && id == event.id
                {
                    let moved = start.distance(event.position) > ui::TOUCH_DRAG_DISTANCE;
                    if event.phase == TouchPhase::Ended && !moved && owner == f && hit.is_none() {
                        menu.field = None;
                        field = None;
                    }
                    if moved || event.phase != TouchPhase::Moved {
                        *outside = None;
                    }
                }
            }
        }
    }
    let request = if menu.edit_menu_request.is_some() {
        menu.edit_menu_request.take()
    } else {
        None
    };
    let layout = field
        .and_then(|f| match f {
            Field::Chat => ui.chat_edit_viewport(),
            Field::Menu(_, f) => ui.menu_edit_viewport(f),
        })
        .filter(|v| v.bounds.width() > 0.0 && v.bounds.height() > 0.0 && v.point_size > 0.0);
    let target = window.and_then(|(_, w, h)| {
        let RawWindowHandle::UiKit(view) = h.get_window_handle() else {
            return None;
        };
        Some((field?, layout?, w, view.ui_view))
    });
    let next = target.as_ref().map(|(f, ..)| *f);
    let changed = native.field != next;
    if changed {
        // SAFETY: only this main-thread system installs and removes the responder.
        unsafe { cinnabar_end_edit() };
        native.field = next;
        native.frame = None;
    }
    crate::ui_resources::update(&mut ui, |p| {
        p.set_platform_text_editor(
            match next {
                Some(Field::Menu(_, f)) => Some(f),
                _ => None,
            },
            next == Some(Field::Chat),
        )
    });
    let Some((f, v, w, view)) = target else {
        return;
    };
    let b = v.bounds;
    let frame = [
        b.min().x() / w.width(),
        b.min().y() / w.height(),
        b.width() / w.width(),
        b.height() / w.height(),
        v.point_size / w.height(),
        v.letter_spacing / w.width(),
    ]
    .map(f64::from);
    let key = (frame, v.oreui_font, view.as_ptr() as usize);
    let view_changed = native
        .frame
        .is_none_or(|(_, _, previous)| previous != key.2);
    if native.frame != Some(key) {
        let [x, y, width, height, size, kern] = frame;
        // SAFETY: the window owns this view; positions are fractions of its logical bounds.
        unsafe {
            cinnabar_layout_edit(
                view.as_ptr().cast(),
                x,
                y,
                width,
                height,
                size,
                kern,
                v.oreui_font,
                matches!(f, Field::Menu(_, MenuField::Port)),
                f == Field::Chat,
            )
        };
        native.frame = Some(key);
    }
    let editor = f.editor(&menu, &runtime);
    if changed
        || view_changed
        || native.value != editor.as_str()
        || native.selection != selection(editor)
    {
        native.publish(editor);
    }
    if let Some((requested, point)) = request
        && matches!(f, Field::Menu(_, active) if active == requested)
    {
        // SAFETY: the focused UIKit field and its host view are live on the main thread.
        unsafe {
            cinnabar_present_edit_menu(
                f64::from(point.x() / w.width()),
                f64::from(point.y() / w.height()),
            )
        };
    }
}
