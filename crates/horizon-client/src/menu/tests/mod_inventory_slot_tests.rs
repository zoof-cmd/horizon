//! Mod inventory slots in the inventory menu (Trinkets' `SurvivalTrinketSlot` and its
//! `InventoryMenuMixin.quickMove`).

use super::*;

/// A ring slot that takes only gold ingots, one at a time, and a cursed one that gives nothing
/// back.
struct RingRules;
impl SlotRules for RingRules {
    fn listens(&self, _: &str) -> bool {
        false
    }
    fn rule(
        &self,
        _: &str,
        _: usize,
        _: &ItemStack,
        _: SlotContext<'_>,
        _: &mut bool,
        _: &mut u32,
    ) {
    }
    fn mod_inventory_slot_rule(
        &self,
        slot: &str,
        _: usize,
        stack: &ItemStack,
        _: Option<u128>,
        may_place: &mut bool,
        max_stack: &mut u32,
    ) {
        if slot == "test:ring" {
            *may_place = &*stack.item == "minecraft:gold_ingot";
            *max_stack = 1;
        }
    }
    fn mod_inventory_slot_may_pickup(
        &self,
        slot: &str,
        _: usize,
        _: &ItemStack,
        _: Option<u128>,
        may_pickup: &mut bool,
    ) {
        *may_pickup = slot != "test:cursed";
    }
}

fn ring_menu(env: &Env) -> Menu {
    let mut menu = Menu::new(Kind::Inventory);
    menu.set_mod_slots(vec![
        ("test:ring".into(), 0),
        ("test:ring".into(), 1),
        ("test:cursed".into(), 0),
    ]);
    menu.settle(env);
    menu
}

/// The mod slots come after the menu's 46, each named by its id and index there.
#[test]
fn mod_slots_follow_the_inventory_menus_own() {
    with_menu(Kind::Inventory, |env, _| {
        let menu = ring_menu(env);
        assert_eq!(menu.slot_count(), INVENTORY_MENU_SLOTS + 3);
        assert_eq!(menu.mod_slot(45), None);
        assert_eq!(menu.mod_slot(47), Some(("test:ring", 1)));
        assert_eq!(menu.mod_slot(48), Some(("test:cursed", 0)));
    });
}

/// A shift-click from the inventory fills each ring slot that takes the stack, one item each,
/// before vanilla's move; what they don't take goes where vanilla puts it (the hotbar).
#[test]
fn a_shift_click_fills_the_mod_slots_that_take_it_first() {
    with_menu(Kind::Inventory, |env, _| {
        let rules = RingRules;
        let env = &Env {
            slot_rules: Some(&rules),
            ..*env
        };
        let mut menu = ring_menu(env);
        // Menu slot 9 is inventory slot 9.
        menu.set_slot(env, 9, stack("gold_ingot", 5));
        menu.click(env, 9, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(46), stack("gold_ingot", 1).as_ref());
        assert_eq!(menu.slot(47), stack("gold_ingot", 1).as_ref());
        // The cursed slot takes anything, one stack up to the item's size.
        assert_eq!(menu.slot(48), stack("gold_ingot", 3).as_ref());
        assert_eq!(menu.slot(9), None);
    });
}

/// The ring slot refuses an item its rule refuses, a cursed slot gives nothing back, and a
/// shift-click out of a ring slot returns its stack to the inventory.
#[test]
fn mod_slot_rules_refuse_and_a_shift_click_takes_out() {
    with_menu(Kind::Inventory, |env, _| {
        let rules = RingRules;
        let env = &Env {
            slot_rules: Some(&rules),
            ..*env
        };
        let mut menu = ring_menu(env);
        menu.carried = stack("dirt", 1);
        menu.click(env, 46, 0, Input::Pickup).unwrap();
        assert_eq!(menu.slot(46), None);
        assert_eq!(menu.carried, stack("dirt", 1));
        menu.click(env, 48, 0, Input::Pickup).unwrap();
        assert_eq!(menu.slot(48), stack("dirt", 1).as_ref());
        menu.click(env, 48, 0, Input::Pickup).unwrap();
        assert_eq!(menu.slot(48), stack("dirt", 1).as_ref());
        assert_eq!(menu.carried, None);
        menu.set_slot(env, 47, stack("gold_ingot", 1));
        menu.click(env, 47, 0, Input::QuickMove).unwrap();
        assert_eq!(menu.slot(47), None);
        assert_eq!(menu.slot(9), stack("gold_ingot", 1).as_ref());
    });
}

/// A veto discards the complete plan, including cursor and ordinary inventory.
#[test]
fn a_vetoed_plan_preserves_every_item() {
    with_menu(Kind::Inventory, |env, _| {
        let rules = RingRules;
        let env = &Env { slot_rules: Some(&rules), ..*env };
        let mut menu = ring_menu(env);
        menu.set_slot(env, 9, stack("gold_ingot", 5));
        let plan = menu.plan_mod_inventory_click(env, 9, 0, Input::QuickMove).unwrap();
        assert_eq!(plan.changes().len(), 3);
        // A listener vetoes one change: dropping the plan is the rollback.
        drop(plan);
        assert_eq!(menu.slot(9), stack("gold_ingot", 5).as_ref());
        assert_eq!(menu.slot(46), None);
        assert_eq!(menu.slot(47), None);
        assert_eq!(menu.slot(48), None);
        assert_eq!(menu.carried, None);
        let total = (0..menu.slot_count()).filter_map(|i| menu.slot(i)).map(|s| s.count).sum::<u32>()
            + menu.carried.as_ref().map_or(0, |s| s.count);
        assert_eq!(total, 5);
        let plan = menu.plan_mod_inventory_click(env, 9, 0, Input::QuickMove).unwrap();
        assert!(plan.commit(&mut menu));
        assert_eq!(menu.slot(9), None);
        assert_eq!(menu.slot(46), stack("gold_ingot", 1).as_ref());
        assert_eq!(menu.slot(47), stack("gold_ingot", 1).as_ref());
        assert_eq!(menu.slot(48), stack("gold_ingot", 3).as_ref());
    });
}

#[test]
fn a_stale_plan_cannot_overwrite_a_new_cursor() {
    with_menu(Kind::Inventory, |env, _| {
        let mut menu = ring_menu(env);
        menu.carried = stack("gold_ingot", 2);
        let plan = menu.plan_mod_inventory_click(env, 46, 0, Input::Pickup).unwrap();
        menu.carried = stack("dirt", 1);
        assert!(!plan.commit(&mut menu));
        assert_eq!(menu.carried, stack("dirt", 1));
        assert_eq!(menu.slot(46), None);
    });
}

#[test]
fn planned_pickup_respects_slot_rules_and_cursor_limit() {
    with_menu(Kind::Inventory, |env, _| {
        let rules = RingRules;
        let env = &Env { slot_rules: Some(&rules), ..*env };
        let mut menu = ring_menu(env);
        menu.carried = stack("dirt", 3);
        let refused = menu.plan_mod_inventory_click(env, 46, 0, Input::Pickup).unwrap();
        assert!(refused.changes().is_empty());
        assert!(refused.commit(&mut menu));
        assert_eq!(menu.carried, stack("dirt", 3));
        assert_eq!(menu.slot(46), None);
        menu.carried = stack("gold_ingot", 3);
        let accepted = menu.plan_mod_inventory_click(env, 46, 0, Input::Pickup).unwrap();
        assert_eq!(accepted.changes().len(), 1);
        assert!(accepted.commit(&mut menu));
        assert_eq!(menu.slot(46), stack("gold_ingot", 1).as_ref());
        assert_eq!(menu.carried, stack("gold_ingot", 2));
        // Discarding a take plan leaves the slot and cursor unchanged.
        let veto = menu.plan_mod_inventory_click(env, 46, 0, Input::Pickup).unwrap();
        assert_eq!(veto.changes().len(), 1);
        drop(veto);
        assert_eq!(menu.slot(46), stack("gold_ingot", 1).as_ref());
        assert_eq!(menu.carried, stack("gold_ingot", 2));
    });
}

#[test]
fn planned_shift_click_moves_both_ways() {
    with_menu(Kind::Inventory, |env, _| {
        let rules = RingRules;
        let env = &Env { slot_rules: Some(&rules), ..*env };
        let mut menu = ring_menu(env);
        menu.set_slot(env, 9, stack("gold_ingot", 1));
        let into = menu.plan_mod_inventory_click(env, 9, 0, Input::QuickMove).unwrap();
        assert!(into.commit(&mut menu));
        assert_eq!(menu.slot(9), None);
        assert_eq!(menu.slot(46), stack("gold_ingot", 1).as_ref());
        let out = menu.plan_mod_inventory_click(env, 46, 0, Input::QuickMove).unwrap();
        assert!(out.commit(&mut menu));
        assert_eq!(menu.slot(9), stack("gold_ingot", 1).as_ref());
        assert_eq!(menu.slot(46), None);
    });
}
