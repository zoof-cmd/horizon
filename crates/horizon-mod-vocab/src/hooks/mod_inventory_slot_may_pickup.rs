//! The `mod_inventory_slot_may_pickup` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Whether a mod inventory slot gives up its stack (`Slot.mayPickup`): slot `index` of the
    /// mod inventory slot `slot` of `player`'s inventory menu, holding `stack`. True arrives;
    /// false keeps the stack in (a cursed accessory). Runs on the server and in the client's
    /// prediction with the read `Host`, as `mod_inventory_slot_rules`.
    #[hook(
        side = "both",
        contract = "listen",
        host = "read",
        cancellable = false,
        neoforge = "none (Curios' ICurioItem.canUnequip)",
        fabric = "none (Trinkets' TrinketCallback.canUnequip)"
    )]
    fn mod_inventory_slot_may_pickup(
        slot: &str,
        index: u32,
        stack: &ItemStack,
        player: Option<u128>,
        may_pickup: &mut bool,
    );
}
