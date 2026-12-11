//! The chunk pregeneration extra (`docs/extras.md`): `/pregen` in the player's own single-player
//! and hosted LAN worlds.
//!
//! A Horizon crate (docs/layers.md): the engine keeps the command and its generator, and asks the
//! hooks whether to offer it ([`HOOKS`], `pregen_command`) when a world opens and after a setting
//! changes. Its setting, `pregen`, keeps its line in `horizon-extras.txt` ([`SETTING`]) and its
//! row in the Extras page's World group ([`SECTION`]). `horizon-official` registers all three.
use horizon_platform::hooks::{Hooks, seat};
use horizon_platform::pages::{Act, Label, Page, Place, Row};
use horizon_platform::settings::Store;
use std::sync::Mutex;

/// The setting's key in `horizon-extras.txt`, as the engine's extras wrote it.
const KEY: &str = "pregen";
const WITHOUT_CHEATS_KEY: &str = "pregenWithoutCheats";
const LABEL: &str = "horizon.extras.pregen";
const ABOUT: &str = "horizon.extras.pregen.tooltip";

/// The switch, one per splitscreen seat (`horizon_platform::hooks::seat`), as each player's
/// extras file had its own before. Only the window that owns the world changes its commands.
pub static HOOKS: Pregen = Pregen {
    seats: Mutex::new(Vec::new()),
};

pub struct Pregen {
    seats: Mutex<Vec<(bool, bool)>>,
}

impl Pregen {
    /// The `pregen` setting of the player whose turn it is.
    pub fn set_enabled(&self, on: bool) {
        self.with(|s| s.0 = on);
    }
    /// Whether the player whose turn it is has it on.
    pub fn enabled(&self) -> bool {
        self.with(|s| s.0)
    }
    pub fn set_without_cheats(&self, on: bool) {
        self.with(|s| s.1 = on);
    }
    pub fn without_cheats(&self) -> bool {
        self.with(|s| s.1)
    }
    fn with<T>(&self, f: impl FnOnce(&mut (bool, bool)) -> T) -> T {
        let mut seats = self.seats.lock().unwrap_or_else(|e| e.into_inner());
        let i = seat();
        if seats.len() <= i {
            seats.resize(i + 1, (false, false));
        }
        f(&mut seats[i])
    }
}

impl Hooks for Pregen {
    fn pregen_command(&self) -> bool {
        self.enabled()
    }
    fn pregen_without_cheats(&self) -> bool {
        self.without_cheats()
    }
}

/// `pregen` in `horizon-extras.txt`, the player's own file in splitscreen: the game loads and
/// saves it on the player's turn, so it is that seat's.
pub static SETTING: Setting = Setting;

pub struct Setting;

impl Store for Setting {
    fn file(&self) -> &'static str {
        "horizon-extras.txt"
    }
    fn owns(&self, key: &str) -> bool {
        key == KEY || key == WITHOUT_CHEATS_KEY
    }
    fn defaults(&self) {
        HOOKS.set_enabled(false);
        HOOKS.set_without_cheats(false);
    }
    fn load(&self, key: &str, value: &str) {
        if let Ok(on) = value.parse() {
            match key {
                KEY => HOOKS.set_enabled(on),
                WITHOUT_CHEATS_KEY => HOOKS.set_without_cheats(on),
                _ => {}
            }
        }
    }
    fn save(&self, line: &mut dyn FnMut(&str, &str)) {
        line(KEY, if HOOKS.enabled() { "true" } else { "false" });
        line(
            WITHOUT_CHEATS_KEY,
            if HOOKS.without_cheats() {
                "true"
            } else {
                "false"
            },
        );
    }
    fn is_default(&self) -> bool {
        !HOOKS.enabled() && !HOOKS.without_cheats()
    }
}

/// Its row on the Extras page, in the World group it always had.
pub static SECTION: Section = Section;

pub struct Section;

impl Page for Section {
    fn id(&self) -> &'static str {
        "horizon-pregen.extras"
    }
    fn title(&self) -> &'static str {
        "horizon.extras.header.world"
    }
    fn place(&self) -> Place {
        Place::Extras
    }
    fn rows(&self, rows: &mut Vec<Row>) {
        rows.push(Row::Toggle {
            label: LABEL,
            on: HOOKS.enabled(),
        });
        rows.push(Row::Toggle {
            label: "horizon.extras.pregen_without_cheats",
            on: HOOKS.without_cheats(),
        });
    }
    fn act(&self, row: usize, act: Act) {
        if matches!(act, Act::Press | Act::PressBack) {
            match row {
                0 => HOOKS.set_enabled(!HOOKS.enabled()),
                1 => HOOKS.set_without_cheats(!HOOKS.without_cheats()),
                _ => {}
            }
        }
    }
    fn tooltip(&self, row: usize) -> Option<Label> {
        match row {
            0 => Some(Label::Key(ABOUT)),
            1 => Some(Label::Key("horizon.extras.pregen_without_cheats.tooltip")),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_hooks::engine::set_seat;

    /// The player's line loads into its seat's setting, the hook and the row show it, a press
    /// flips it, and the line saved says what it is now; the other seats keep theirs.
    #[test]
    fn the_setting_loads_shows_flips_and_saves_per_seat() {
        set_seat(1);
        assert!(SETTING.is_default() && SETTING.owns("pregen") && !SETTING.owns("pregenKey"));
        assert!(!HOOKS.pregen_command());
        SETTING.load("pregen", "true");
        assert!(HOOKS.pregen_command());
        let mut rows = Vec::new();
        SECTION.rows(&mut rows);
        let shown = Row::Toggle {
            label: "horizon.extras.pregen",
            on: true,
        };
        assert_eq!(
            rows,
            [
                shown,
                Row::Toggle {
                    label: "horizon.extras.pregen_without_cheats",
                    on: false,
                }
            ]
        );
        SECTION.act(0, Act::Press);
        assert!(!HOOKS.pregen_command());
        SECTION.act(1, Act::Press);
        assert!(HOOKS.pregen_without_cheats());
        let mut saved = Vec::new();
        SETTING.save(&mut |key, value| saved.push(format!("{key}:{value}")));
        assert_eq!(saved, ["pregen:false", "pregenWithoutCheats:true"]);
        SECTION.act(1, Act::Press);
        SETTING.load("pregen", "true");
        set_seat(0);
        assert!(!HOOKS.enabled(), "P1 keeps its own");
        set_seat(1);
        assert!(HOOKS.enabled() && !SETTING.is_default());
        // A value that isn't a switch changes nothing.
        SETTING.load("pregen", "yes");
        assert!(HOOKS.enabled());
        // Seat 1 switches to a profile whose file has no `pregen`: the load starts from the
        // default, and seat 0 keeps its own.
        set_seat(0);
        SETTING.load("pregen", "true");
        set_seat(1);
        SETTING.defaults();
        assert!(!HOOKS.pregen_command() && SETTING.is_default());
        set_seat(0);
        assert!(HOOKS.enabled(), "P1's stays");
        SETTING.defaults();
    }
}
