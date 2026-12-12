use super::*;

impl Game<'_> {
    /// What a mod inventory slot takes: slot `index` of the mod inventory slot `slot` of a
    /// player's inventory menu, asked about `stack`. `may_place` and `max_stack` arrive holding
    /// the slot's own answers. A read-only fire, on the server and in the client's prediction.
    #[inline(never)]
    pub(in crate::game) fn native_mod_inventory_slot_rules(
        &self,
        call: mod_api::__private::ModInventorySlotRulesCall<'_>,
    ) {
        self.fire_mod_inventory_slot_rules(call);
    }

    /// Whether a mod inventory slot gives up `stack`; `may_pickup` arrives true.
    #[inline(never)]
    pub(in crate::game) fn native_mod_inventory_slot_may_pickup(
        &self,
        call: mod_api::__private::ModInventorySlotMayPickupCall<'_>,
    ) {
        self.fire_mod_inventory_slot_may_pickup(call);
    }

    /// Where a screen shows a mod inventory slot; `position` arrives holding the game's own place.
    #[inline(never)]
    pub(in crate::game) fn native_mod_inventory_slot_position(
        &self,
        call: mod_api::__private::ModInventorySlotPositionCall<'_>,
    ) {
        self.fire_mod_inventory_slot_position(call);
    }
}
