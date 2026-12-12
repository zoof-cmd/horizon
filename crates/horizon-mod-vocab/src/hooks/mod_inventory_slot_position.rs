//! The `mod_inventory_slot_position` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Where `screen` shows slot `index` of the local player's mod inventory slot `slot`: its
    /// item box's top-left corner, in GUI pixels from the window's top-left corner, as a
    /// container screen's slot `x`/`y`. The game's own place arrives (a column left of the
    /// window, after the slots before it); `None` hides the slot: it is neither drawn nor
    /// clicked, as Trinkets' slot groups that open on hover. Asked each frame the screen is
    /// drawn, for every mod slot; answer fast.
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (Curios' screen layout)",
        fabric = "none (Trinkets' TrinketScreenManager)"
    )]
    fn mod_inventory_slot_position(
        screen: ModInventoryScreen,
        slot: &str,
        index: u32,
        position: &mut Option<(i32, i32)>,
    );
}
