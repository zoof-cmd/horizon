//! The `mod_inventory_slot_rules` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// What a mod inventory slot takes (`Slot.mayPlace`, `Slot.getMaxStackSize`): slot `index`
    /// of the mod inventory slot `slot` (`trinkets:hand/ring`) of `player`'s inventory menu.
    /// The slot's own answers arrive first: any stack, up to the item's own size. The maximum is
    /// bounded to 1–99 and the item's size. A refusal also passes the slot by in a shift-click.
    /// Runs on the server and in the client's prediction with the read `Host`: a query, so it
    /// can neither write nor cancel. Answer from the stack and the host alone, the same on both
    /// sides, and fast. `player` is None where the asking side knows no player.
    #[hook(
        side = "both",
        contract = "listen",
        host = "read",
        cancellable = false,
        neoforge = "none (Curios' ICurioItem.canEquip)",
        fabric = "none (Trinkets' TrinketCallback.canEquip)"
    )]
    fn mod_inventory_slot_rules(
        slot: &str,
        index: u32,
        stack: &ItemStack,
        player: Option<u128>,
        may_place: &mut bool,
        max_stack: &mut u32,
    );
}
