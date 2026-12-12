//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;

/// The server host's methods of the `mod_inventory` area, implemented by the game and reached
/// through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait ModInventoryServerHost {
    /// Side: server.
    /// Sets the mod inventory slots `player`'s inventory menu shows after its own 46, in this
    /// order (Trinkets' `InventoryMenuMixin`). The stacks are kept by slot id: a slot that stays
    /// keeps its stacks, one that comes back has them again. The stacks of a slot that went, or
    /// past a slot's new count, go to the player's inventory, else to the ground, each with a
    /// `mod_slot_will_change`/`mod_slot_changed` notice (source `reload`). An id named twice
    /// keeps its first. False, and nothing changes, for a player not online.
    #[access(WorldOnly)]
    fn player_set_mod_inventory_slots(
        &mut self,
        player: PlayerRef,
        slots: Vec<ModInventorySlot>,
    ) -> bool;

    /// Side: server.
    /// The mod inventory slots `player`'s inventory menu shows, in order; empty for a player not
    /// online or with none.
    #[access(WorldOnly)]
    fn player_mod_inventory_slots(&self, player: PlayerRef) -> Vec<ModInventorySlot>;

    /// Side: server.
    /// The stack in `player`'s mod inventory slot `slot` at `index`; None when it is empty or
    /// the player has no such slot.
    #[access(WorldOnly)]
    fn player_mod_inventory_stack(
        &self,
        player: PlayerRef,
        slot: &str,
        index: u32,
    ) -> Option<ItemStack>;

    /// Side: server.
    /// Puts `stack` in `player`'s mod inventory slot `slot` at `index`, as given (no slot rule is
    /// asked), after `mod_slot_will_change` (source `source`) lets it, then tells
    /// `mod_slot_changed`. False, and nothing changes, when a listener cancelled it, or for a
    /// player not online or a slot they don't have.
    #[access(WorldOnly)]
    fn player_set_mod_inventory_stack(
        &mut self,
        player: PlayerRef,
        slot: &str,
        index: u32,
        stack: Option<ItemStack>,
        source: &str,
    ) -> bool;
}

/// The client host's methods of the `mod_inventory` area, implemented by the game and reached
/// through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ModInventoryClientHost {
    /// Side: client.
    /// The mod inventory slots the local player's inventory menu shows, in order.
    #[access(WorldOnly)]
    fn local_mod_inventory_slots(&self) -> Vec<ModInventorySlot>;

    /// Side: client.
    /// The stack in the local player's mod inventory slot `slot` at `index`, as the client has it.
    #[access(WorldOnly)]
    fn local_mod_inventory_stack(&self, slot: &str, index: u32) -> Option<ItemStack>;
}
