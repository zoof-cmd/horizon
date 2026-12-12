//! The slots mods add to a player's own inventory menu after its 46 (Trinkets' and Curios'
//! accessory slots, which add them with mixins to `InventoryMenu`). The server sets a player's
//! slots with [`PlayerRef`](crate::PlayerRef)'s host call `player_set_mod_inventory_slots`; the
//! game keeps their stacks with the player, saves them, shows them on the inventory screens and
//! clicks them as any menu slot. A mod answers `mod_inventory_slot_rules` for what a slot takes,
//! `mod_inventory_slot_may_pickup` for what it gives back, and `mod_inventory_slot_position` for
//! where the screen shows it.

/// One mod inventory slot of a player's list: its id, how many slots it has, and the sprite its
/// empty slots show.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub struct ModInventorySlot {
    /// The slot's id, namespaced (`trinkets:hand/ring`): its stacks are kept by it.
    pub id: String,
    /// How many slots it has.
    pub count: u32,
    /// The GUI sprite an empty slot of it shows (`trinkets:gui/slots/ring`, from
    /// `textures/gui/sprites/`), if any.
    pub icon: Option<String>,
}

impl ModInventorySlot {
    /// `count` slots of id `id`, with no icon.
    pub fn new(id: impl Into<String>, count: u32) -> Self {
        Self {
            id: id.into(),
            count,
            icon: None,
        }
    }

    /// The same slots showing `icon` while empty.
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }
}

/// The screen a `mod_inventory_slot_position` ask is about.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
pub enum ModInventoryScreen {
    /// The survival inventory (`InventoryScreen`).
    Survival,
    /// The creative screen's inventory tab (`CreativeModeInventoryScreen`).
    Creative,
}
