//! Planning an inventory-menu click without mutating the live menu.
use super::{Env, Input, ItemStack, Kind, Menu, MutationStamp};
use std::sync::Arc;

/// One mod slot changed by a planned click.
#[derive(Clone, Debug, PartialEq)]
pub struct ModSlotChange {
    pub id: Arc<str>,
    pub index: usize,
    pub old: Option<ItemStack>,
    pub new: Option<ItemStack>,
}

/// A private working copy, including the cursor, player slots and click state.
/// Inspect the changes and ask all veto hooks before committing it.
pub struct ModInventoryClick {
    stamp: MutationStamp,
    staged: Menu,
    changes: Vec<ModSlotChange>,
}

impl ModInventoryClick {
    pub fn changes(&self) -> &[ModSlotChange] {
        &self.changes
    }

    /// Installs the entire working copy only if the source menu did not change
    /// after planning. Returns false without modifying it on a stale plan.
    pub fn commit(self, menu: &mut Menu) -> bool {
        if menu.mutation_stamp() != self.stamp {
            return false;
        }
        menu.install_state(self.staged);
        true
    }
}

impl Menu {
    /// Plans a click on a clone. Neither an error nor a discarded plan changes
    /// the source, so a veto retains all items, including the cursor.
    pub fn plan_mod_inventory_click(
        &self,
        env: &Env,
        slot: i32,
        button: i32,
        input: Input,
    ) -> Result<ModInventoryClick, &'static str> {
        if self.kind() != Kind::Inventory {
            return Err("mod inventory: not an inventory menu");
        }
        let stamp = self.mutation_stamp();
        let mut staged = self.clone();
        staged.click(env, slot, button, input)?;
        let mut changes = Vec::new();
        for i in super::INVENTORY_MENU_SLOTS..self.slot_count() {
            let old = self.slot(i).cloned();
            let new = staged.slot(i).cloned();
            if old != new {
                let (id, index) = self.mod_slot(i).expect("inventory mod slot");
                changes.push(ModSlotChange { id: id.into(), index, old, new });
            }
        }
        Ok(ModInventoryClick { stamp, staged, changes })
    }
}
