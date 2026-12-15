//! The `entity_interact` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0057

pub trait Hooks {
    /// A player right-clicks, in the level `dimension` (a `&str`), the entity `entity` (`Entity.getId`) of type
    /// `kind` (`minecraft:cow`) with `hand` (`Hand::Main` or `Hand::Off`), holding `stack` (none in an
    /// empty hand): where `Player.interactOn` starts, before the entity's own
    /// `interact` and the item's `interactLivingEntity`. `player` identifies
    /// the clicker when its handle is available. Both logical sides
    /// answer independently, once per hand, main hand before off hand.
    /// A consuming client result ends the loop; only Success swings there.
    /// SuccessServer and Consume consume without a client swing. Fail stops
    /// the click without swinging; Pass and TryWithEmptyHand fall through.
    /// A server-only answer leaves the client's off-hand prediction unchanged.
    /// ClientHost permits reads and local effects, not authoritative writes.
    #[hook(
        side = "both",
        version = 3,
        contract = "replace",
        out = "result",
        neoforge = "PlayerInteractEvent.EntityInteract"
    )]
    fn entity_interact(
        dimension: &str,
        hand: Hand,
        entity: i32,
        kind: &str,
        stack: Option<&ItemStack>,
        player: Option<PlayerRef>,
        result: &mut Option<InteractionResult>,
    );
}
