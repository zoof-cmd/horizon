    use super::*;
    use mod_api::{Flow, Hooks, Host, ModEntry, ModSlotChangedEvent, ModSlotWillChangeEvent};
    use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};

    struct Listener { veto: Arc<AtomicBool>, changed: Arc<AtomicUsize> }
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn mod_slot_will_change(&self, _: &dyn Host, _: &mut ModSlotWillChangeEvent<'_>) -> Flow {
            if self.veto.load(Ordering::SeqCst) { Flow::Cancel } else { Flow::Continue }
        }
        fn mod_slot_changed(&self, _: &dyn Host, _: &mut ModSlotChangedEvent<'_>) {
            self.changed.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn server_mod_click_is_atomic_on_veto_and_notifies_after_commit() {
        let veto = Arc::new(AtomicBool::new(true));
        let changed = Arc::new(AtomicUsize::new(0));
        let listener = Listener { veto: veto.clone(), changed: changed.clone() };
        mod_platform::testing::with_mods(vec![ModEntry::new("test", Box::new(listener))].into(), || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                let player = game.player(13).unwrap();
                assert!(game.player_set_mod_inventory_slots(player, vec![mod_api::ModInventorySlot::new("test:ring", 1)]));
                game.lan.as_mut().unwrap().hub.guests.update_connection(13, |guest| {
                    guest.carried = Some(ItemStack::new("minecraft:gold_ingot", 3));
                    guest.inventory[9] = Some(ItemStack::new("minecraft:gold_ingot", 2));
                });
                let click = play::ContainerClick { container: 0, state: 0, slot: 46, button: 0, input: 0, changed: Vec::new(), carried: None };
                assert!(game.lan_inventory_click(13, &click));
                let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert_eq!(guest.carried.as_ref().unwrap().count, 3);
                assert_eq!(guest.inventory[9].as_ref().unwrap().count, 2);
                assert_eq!(guest.carried.as_ref().map_or(0, |s| s.count) + guest.inventory.iter().flatten().map(|s| s.count).sum::<u32>() + game.player_mod_inventory_stack(player, "test:ring", 0).map_or(0, |s| s.count), 5);
                assert!(game.player_mod_inventory_stack(player, "test:ring", 0).is_none());
                assert_eq!(changed.load(Ordering::SeqCst), 0);
                veto.store(false, Ordering::SeqCst);
                assert!(game.lan_inventory_click(13, &click));
                let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert!(guest.carried.is_none());
                assert_eq!(guest.inventory[9].as_ref().unwrap().count, 2);
                assert_eq!(guest.carried.as_ref().map_or(0, |s| s.count) + guest.inventory.iter().flatten().map(|s| s.count).sum::<u32>() + game.player_mod_inventory_stack(player, "test:ring", 0).map_or(0, |s| s.count), 5);
                assert_eq!(game.player_mod_inventory_stack(player, "test:ring", 0).unwrap().count, 3);
                assert_eq!(changed.load(Ordering::SeqCst), 1);
                let shift_out = play::ContainerClick { container: 0, state: 0, slot: 46, button: 0, input: 1, changed: Vec::new(), carried: None };
                assert!(game.lan_inventory_click(13, &shift_out));
                assert!(game.player_mod_inventory_stack(player, "test:ring", 0).is_none());
                let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert!(guest.carried.is_none());
                let total = guest.inventory.iter().flatten().map(|stack| stack.count).sum::<u32>();
                assert_eq!(total, 5);
                assert_eq!(changed.load(Ordering::SeqCst), 2);
                let shift_in = play::ContainerClick { container: 0, state: 0, slot: 9, button: 0, input: 1, changed: Vec::new(), carried: None };
                assert!(game.lan_inventory_click(13, &shift_in));
                assert_eq!(game.player_mod_inventory_stack(player, "test:ring", 0).unwrap().count, 5);
                let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
                assert!(guest.carried.is_none());
                let total = guest.inventory.iter().flatten().map(|stack| stack.count).sum::<u32>()
                    + game.player_mod_inventory_stack(player, "test:ring", 0).map_or(0, |stack| stack.count);
                assert_eq!(total, 5);
                assert_eq!(changed.load(Ordering::SeqCst), 3);
            });
        });
    }
