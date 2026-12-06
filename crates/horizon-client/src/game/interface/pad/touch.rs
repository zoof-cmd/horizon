//! The on-screen touch controls (`horizon_client::touch`), shown when the controller settings
//! turn them on (`touch` in horizon-controller.txt, off by default). A finger that lands on the
//! world in play drives them: the joystick and the buttons press the pad's buttons, which go
//! through the same bindings as a controller's, and a drag turns the view. A finger that lands
//! on a menu is its mouse: winit gives touches as `Touch` events only, and no system makes a
//! mouse of them for this window.
use super::{Button, EventLoopCtl, Game, PadState};
use crate::game::input_trace::InputOrigin;
use horizon_client::debug_keys::KeyAction;
use horizon_client::hud::HudBatch;
use horizon_client_render::touch::{self, Control, Settings, TouchControls, layout};
use std::time::Instant;
use winit::event::{ElementState, MouseButton, Touch, TouchPhase, WindowEvent};
use winit::keyboard::KeyCode;
use winit::window::WindowId;

/// The layout, beside options.txt: `touch::Settings` as JSON. There is no editor yet; a missing
/// or unreadable file gives the defaults.
const LAYOUT_FILE: &str = "horizon-touch.json";
/// The swap-hands token an offhand button sends (`touch.rs`'s `SWAP_HANDS`).
const SWAP_HANDS: &str = "action:key.swapOffhand";

/// The touch controls and the finger a menu reads as its mouse.
#[derive(Default)]
pub(in crate::game) struct TouchPad {
    controls: TouchControls,
    /// The layout file was read.
    loaded: bool,
    /// The finger that is the menu's mouse while it is down.
    mouse: Option<u64>,
}

impl Game<'_> {
    pub(super) fn touch_on(&self) -> bool {
        self.settings.controller.touch
    }

    /// In play with nothing over the world: fingers drive the controls.
    fn touch_plays(&self) -> bool {
        self.touch_on()
            && self.focused
            && self.player.is_some()
            && !self.pause
            && !self.pad_in_menu()
            && !self.scripted_run()
    }

    /// Reads the layout the first time the controls are wanted.
    fn touch_load(&mut self) {
        if std::mem::replace(&mut self.pad.desk_touch.loaded, true) {
            return;
        }
        let path = Self::options_path().with_file_name(LAYOUT_FILE);
        self.pad.desk_touch.controls.settings = if path.is_file() {
            Settings::load(&path)
        } else {
            let mut settings = Settings::default();
            // Its button opens Starling's touch settings screen, which Horizon doesn't have.
            settings.button_visibility[Control::Settings as usize] = layout::HIDDEN;
            settings
        };
    }

    /// The window's size in pixels, never zero.
    fn touch_surface(&self) -> Option<(u32, u32)> {
        let size = self.window.as_ref()?.inner_size();
        Some((size.width.max(1), size.height.max(1)))
    }

    /// winit's `Touch`. Returns whether it was used: always, while the controls are on.
    pub(in crate::game) fn touch_window_event(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        touch: &Touch,
    ) -> bool {
        if !self.touch_on() {
            return false;
        }
        let Some((width, height)) = self.touch_surface() else {
            return false;
        };
        let point = [
            touch.location.x as f32 / width as f32,
            touch.location.y as f32 / height as f32,
        ];
        let started = touch.phase == TouchPhase::Started;
        let ended = matches!(touch.phase, TouchPhase::Ended | TouchPhase::Cancelled);
        // A finger the controls hold, or a new one on the world in play.
        let controls =
            self.pad.desk_touch.controls.owns_pointer(touch.id) || (started && self.touch_plays());
        if !controls {
            self.touch_as_mouse(event_loop, id, touch, started, ended);
            return true;
        }
        self.touch_load();
        self.last_input = Instant::now();
        self.pad.desk_touch.controls.viewport(width, height);
        if started && self.pad.desk_touch.controls.control_at(point).is_none() && !self.spectator() {
            // The hotbar's slots take a tap, as in Bedrock's touch controls.
            let (gui_width, gui_height) = self.gui_size();
            let at = [point[0] * gui_width, point[1] * gui_height];
            if let Some(slot) = touch::hotbar_slot(gui_width, gui_height, at) {
                self.selected = slot;
                self.pad.desk_touch.controls.ignore(touch.id);
                return true;
            }
        }
        let drag = self
            .pad
            .desk_touch
            .controls
            .update(touch.id, point, started, ended);
        if drag != [0.0; 2] && self.touch_plays() {
            let settings = &self.pad.desk_touch.controls.settings;
            let [yaw, pitch] = touch::camera_delta(drag, width, height, settings);
            // Entity.turn's units, as the right stick's turn (`pad_look`).
            self.look_turn(f64::from(yaw) / 0.15, f64::from(pitch) / 0.15);
        }
        true
    }

    /// A finger on a menu: the first one down moves the pointer and holds the left button.
    fn touch_as_mouse(
        &mut self,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        touch: &Touch,
        started: bool,
        ended: bool,
    ) {
        match self.pad.desk_touch.mouse {
            None if started => self.pad.desk_touch.mouse = Some(touch.id),
            Some(finger) if finger == touch.id => {}
            // Another finger, or one that went down in play.
            _ => return,
        }
        let device_id = touch.device_id;
        self.handle_window_event(
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id,
                position: touch.location,
            },
            InputOrigin::User,
        );
        if started || ended {
            if ended {
                self.pad.desk_touch.mouse = None;
            }
            let state = if started {
                ElementState::Pressed
            } else {
                ElementState::Released
            };
            self.handle_window_event(
                event_loop,
                id,
                WindowEvent::MouseInput {
                    device_id,
                    state,
                    button: MouseButton::Left,
                },
                InputOrigin::User,
            );
        }
    }

    /// This poll's buttons and sticks from the fingers, merged into the pads' (`poll_pads`).
    pub(super) fn touch_poll(&mut self) -> PadState {
        if !self.touch_on() {
            return PadState::default();
        }
        self.touch_load();
        if !self.touch_plays() {
            // A menu, the pause or a lost focus lets go of every finger in play.
            self.pad.desk_touch.controls.clear();
            return PadState::default();
        }
        if let Some((width, height)) = self.touch_surface() {
            self.pad.desk_touch.controls.viewport(width, height);
        }
        let controls = &mut self.pad.desk_touch.controls;
        // Without a pointer to aim along, attack and use act on the crosshair in every scheme.
        controls.force_crosshair = true;
        // The shortcut buttons press the pad buttons their actions are bound to by default.
        if std::mem::take(&mut controls.chat_requested) {
            controls.tap(Button::DPadUp);
        }
        if std::mem::take(&mut controls.perspective_requested) {
            controls.tap(Button::Select);
        }
        for (token, down) in controls.key_events() {
            if down && token == SWAP_HANDS {
                controls.tap(Button::West);
            }
        }
        let debug = std::mem::take(&mut controls.debug_requested);
        let options = std::mem::take(&mut controls.settings_requested);
        let clicked = controls.take_clicked();
        let mut state = controls.poll_state();
        // A short tap on the world (with `crosshair_gestures`) uses what the crosshair is on.
        if controls.take_tap() == Some(false) {
            state.triggers[0] = 1.0;
        }
        if clicked {
            self.audio.play_button_click();
        }
        if debug {
            self.debug_key(KeyCode::F3, KeyAction::Press);
            self.debug_key(KeyCode::F3, KeyAction::Release);
        }
        if options {
            self.open_options(false);
        }
        state
    }

    /// Draws the controls over the HUD while they play.
    pub(in crate::game) fn draw_touch_controls(&self, batch: &mut HudBatch) {
        if self.touch_plays() {
            self.pad.desk_touch.controls.draw(batch, &self.gui.atlas);
        }
    }
}
