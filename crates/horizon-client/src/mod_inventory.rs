//! A player's mod inventory slots: the slots mods add to the player's own inventory menu after
//! its 46 (Trinkets' and Curios' accessory slots, which they add with mixins). The server sets a
//! player's slots as an ordered list of slot ids with their counts (`ModInventorySlot`); the
//! stacks are the game's, kept by slot id, so a slot that goes and comes back keeps its stacks,
//! and saved with the player (`horizon:mod_inventory`). Stacks of ids no list names (their mod was
//! removed) stay saved, never shown.
use crate::items::ItemStack;
use horizon_core::nbt::Tag;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The NBT key of a player's mod inventory in their saved data.
pub const SAVE_KEY: &str = "horizon:mod_inventory";

/// The first game slot id of the mod slots on the inventory screens; slot `k` of the menu's mod
/// slots (menu slot `46 + k`) is `GAME_SLOTS + k`.
pub const GAME_SLOTS: usize = 2000;

/// One mod inventory slot of a player's list: its id (`trinkets:hand/ring`), how many slots it
/// has, and the sprite its empty slots show (`trinkets:gui/slots/ring`), if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModInventorySlot {
    pub id: Arc<str>,
    pub count: usize,
    pub icon: Option<Arc<str>>,
}

/// A player's mod inventory slots and their stacks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModInventory {
    slots: Vec<ModInventorySlot>,
    stacks: BTreeMap<Arc<str>, Vec<Option<ItemStack>>>,
}

impl ModInventory {
    /// The player's slots, in menu order.
    pub fn slots(&self) -> &[ModInventorySlot] {
        &self.slots
    }

    /// Every slot as the menu shows it, in order: its id and index there.
    pub fn menu_slots(&self) -> Vec<(Arc<str>, usize)> {
        self.slots
            .iter()
            .flat_map(|slot| (0..slot.count).map(move |index| (slot.id.clone(), index)))
            .collect()
    }

    /// How many slots the menu shows.
    pub fn len(&self) -> usize {
        self.slots.iter().map(|slot| slot.count).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The id and index of the menu's mod slot `k`.
    pub fn at(&self, mut k: usize) -> Option<(&ModInventorySlot, usize)> {
        for slot in &self.slots {
            if k < slot.count {
                return Some((slot, k));
            }
            k -= slot.count;
        }
        None
    }

    /// The menu's mod slot `k` of slot `id`'s `index`.
    pub fn position(&self, id: &str, index: usize) -> Option<usize> {
        let mut k = 0;
        for slot in &self.slots {
            if &*slot.id == id {
                return (index < slot.count).then_some(k + index);
            }
            k += slot.count;
        }
        None
    }

    /// The stack in slot `id`'s `index`, shown or not.
    pub fn get(&self, id: &str, index: usize) -> Option<&ItemStack> {
        self.stacks.get(id)?.get(index)?.as_ref()
    }

    /// Slot `id`'s `index`, for a write; None when the player has no such slot shown.
    pub fn get_mut(&mut self, id: &str, index: usize) -> Option<&mut Option<ItemStack>> {
        let count = self.slots.iter().find(|slot| &*slot.id == id)?.count;
        if index >= count {
            return None;
        }
        let stacks = self.stacks.entry(id.into()).or_default();
        if stacks.len() < count {
            stacks.resize(count, None);
        }
        stacks.get_mut(index)
    }

    /// The menu's mod slot `k`, for a write.
    pub fn slot_mut(&mut self, k: usize) -> Option<&mut Option<ItemStack>> {
        let (slot, index) = self.at(k)?;
        let id = slot.id.clone();
        self.get_mut(&id, index)
    }

    /// Replaces the player's slots with `slots` (an id named twice keeps its first). The stacks
    /// of a slot that went, or of an index past a slot's new count, come back, with where they
    /// were, for the caller to give to the player; the rest stay where they are.
    pub fn set_slots(
        &mut self,
        slots: Vec<ModInventorySlot>,
    ) -> Vec<(Arc<str>, usize, ItemStack)> {
        let mut kept: Vec<ModInventorySlot> = Vec::with_capacity(slots.len());
        for slot in slots {
            if !kept.iter().any(|k| k.id == slot.id) {
                kept.push(slot);
            }
        }
        let mut displaced = Vec::new();
        for (id, stacks) in &mut self.stacks {
            // A slot no list names was a mod's that is gone, or not yet set: kept unless it was shown.
            let was_shown = self.slots.iter().any(|slot| slot.id == *id);
            let count = match kept.iter().find(|slot| slot.id == *id) {
                Some(slot) => slot.count,
                None if was_shown => 0,
                None => continue,
            };
            for (index, stack) in stacks.iter_mut().enumerate().skip(count) {
                if let Some(stack) = stack.take() {
                    displaced.push((id.clone(), index, stack));
                }
            }
            stacks.truncate(count);
        }
        self.stacks.retain(|_, stacks| stacks.iter().any(Option::is_some));
        self.slots = kept;
        displaced
    }

    /// The saved form: the slots in order (`slots`: id, count, icon) and, by slot id, the
    /// stacks with their indexes (`stacks`). None when there is nothing to keep.
    pub fn to_nbt(&self) -> Option<Tag> {
        let stacks: Vec<(&str, Tag)> = self
            .stacks
            .iter()
            .filter(|(_, stacks)| stacks.iter().any(Option::is_some))
            .map(|(id, stacks)| (&**id, horizon_items::item_nbt::encode_items(stacks)))
            .collect();
        if stacks.is_empty() && self.slots.is_empty() {
            return None;
        }
        let slots = self
            .slots
            .iter()
            .map(|slot| {
                let mut entries = vec![
                    ("id", Tag::String((&*slot.id).into())),
                    ("count", Tag::Int(slot.count as i32)),
                ];
                if let Some(icon) = &slot.icon {
                    entries.push(("icon", Tag::String((&**icon).into())));
                }
                Tag::compound(entries)
            })
            .collect();
        Some(Tag::compound([
            ("slots", Tag::List(slots)),
            ("stacks", Tag::compound(stacks)),
        ]))
    }

    /// Reads the saved form back.
    pub fn from_nbt(tag: &Tag) -> Self {
        let text = |tag: Option<&Tag>| match tag {
            Some(Tag::String(s)) => Some(Arc::<str>::from(s.to_string_lossy())),
            _ => None,
        };
        let slots = match tag.get("slots") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|slot| {
                    let count = match slot.get("count") {
                        Some(Tag::Int(n)) => usize::try_from(*n).ok()?,
                        _ => return None,
                    };
                    Some(ModInventorySlot {
                        id: text(slot.get("id"))?,
                        count,
                        icon: text(slot.get("icon")),
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut stacks = BTreeMap::new();
        if let Some(Tag::Compound(entries)) = tag.get("stacks") {
            for (id, list) in entries {
                // Indexes are a byte: a slot holds at most 256.
                let mut read = horizon_items::item_nbt::decode_items(Some(list), 256);
                if let Some(last) = read.iter().rposition(Option::is_some) {
                    read.truncate(last + 1);
                    stacks.insert(Arc::from(id.to_string_lossy()), read);
                }
            }
        }
        Self { slots, stacks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(id: &str, count: usize) -> ModInventorySlot {
        ModInventorySlot {
            id: id.into(),
            count,
            icon: None,
        }
    }

    fn gold(count: u32) -> ItemStack {
        ItemStack::new("minecraft:gold_ingot", count)
    }

    /// A slot that shrinks or goes gives back the stacks past its new count; a slot that comes
    /// back keeps what it held, and the menu's order follows the list.
    #[test]
    fn setting_slots_gives_back_what_no_longer_fits() {
        let mut inventory = ModInventory::default();
        inventory.set_slots(vec![slot("t:ring", 2), slot("t:belt", 1)]);
        *inventory.get_mut("t:ring", 1).unwrap() = Some(gold(1));
        *inventory.get_mut("t:belt", 0).unwrap() = Some(gold(2));
        assert_eq!(inventory.position("t:belt", 0), Some(2));
        let back = inventory.set_slots(vec![slot("t:belt", 1), slot("t:ring", 1)]);
        assert_eq!(back, vec![(Arc::from("t:ring"), 1, gold(1))]);
        assert_eq!(inventory.menu_slots()[0], (Arc::from("t:belt"), 0));
        assert_eq!(inventory.get("t:belt", 0), Some(&gold(2)));
        assert!(inventory.get_mut("t:ring", 1).is_none());
    }

    /// The saved form gives back the same slots, in order with their icons, and the stacks by
    /// slot id and index.
    #[test]
    fn the_saved_form_reads_back_the_same() {
        let mut inventory = ModInventory::default();
        let ring = ModInventorySlot {
            icon: Some("t:gui/ring".into()),
            ..slot("t:ring", 3)
        };
        inventory.set_slots(vec![ring, slot("t:cape", 1)]);
        *inventory.get_mut("t:ring", 2).unwrap() = Some(gold(1));
        *inventory.get_mut("t:cape", 0).unwrap() = Some(gold(3));
        let read = ModInventory::from_nbt(&inventory.to_nbt().unwrap());
        assert_eq!(read, inventory);
        assert_eq!(ModInventory::default().to_nbt(), None);
    }
}
impl ModInventory {
    /// Builds the visible state using the connection's item and component registries.
    /// Hidden stacks are not sent; invalid slot limits are reported before allocation.
    pub fn to_sync(
        &self,
        builtin: &horizon_protocol::registry::Builtin,
        dynamic: &horizon_protocol::registry::Dynamic,
    ) -> horizon_protocol::Result<horizon_protocol::mod_inventory::Message> {
        use horizon_protocol::mod_inventory::{Message, Slot, validate_slots};
        let slots: Vec<Slot> = self.slots.iter().map(|slot| Slot {
            id: slot.id.to_string(),
            count: slot.count,
            icon: slot.icon.as_ref().map(ToString::to_string),
        }).collect();
        let total = validate_slots(&slots)?;
        let item_id = |name: &str| builtin.get("minecraft:item")
            .and_then(|ids| ids.id(name)).unwrap_or(0);
        let synced_id = |registry: &str, name: &str| builtin.get(registry)
            .and_then(|ids| ids.id(name)).or_else(|| dynamic.id(registry, name));
        let mut stacks = Vec::with_capacity(total);
        for slot in &self.slots {
            for index in 0..slot.count {
                stacks.push(crate::lan::guest::stack_to_network(
                    item_id, synced_id, &self.get(&slot.id, index).cloned(),
                ));
            }
        }
        Ok(Message { slots, stacks })
    }

    /// Rebuilds the displayed inventory from a complete snapshot. Unknown item
    /// ids and non-positive counts are normalized as in other network packets.
    pub fn from_sync(
        message: &horizon_protocol::mod_inventory::Message,
        builtin: &horizon_protocol::registry::Builtin,
        dynamic: &horizon_protocol::registry::Dynamic,
    ) -> horizon_protocol::Result<Self> {
        let total = horizon_protocol::mod_inventory::validate_slots(&message.slots)?;
        if total != message.stacks.len() {
            return Err(horizon_protocol::Error::new("mod inventory: stack count does not match slots"));
        }
        let mut result = Self::default();
        let mut at = 0;
        for slot in &message.slots {
            let id: Arc<str> = Arc::from(slot.id.as_str());
            if result.slots.iter().any(|old| old.id == id) {
                return Err(horizon_protocol::Error::new("mod inventory: duplicate slot id"));
            }
            let stacks: Vec<_> = message.stacks[at..at + slot.count].iter().map(|stack| {
                stack.as_ref().and_then(|stack| {
                    let decoded = crate::item_sync::from_network(stack, builtin, dynamic);
                    (decoded.count > 0).then_some(decoded)
                })
            }).collect();
            at += slot.count;
            result.slots.push(ModInventorySlot {
                id: id.clone(), count: slot.count,
                icon: slot.icon.as_deref().map(Arc::from),
            });
            if stacks.iter().any(Option::is_some) {
                result.stacks.insert(id, stacks);
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use horizon_protocol::registry::{Builtin, Dynamic, Ids};

    #[test]
    fn sync_round_trip_preserves_slots_and_stacks() {
        let mut builtin = Builtin::default();
        builtin.registries.insert("minecraft:item".into(), Ids::from_names(vec![
            "minecraft:air".into(), "minecraft:gold_ingot".into(),
        ]));
        let dynamic = Dynamic::default();
        let mut inventory = ModInventory::default();
        inventory.set_slots(vec![
            ModInventorySlot { id: "t:ring".into(), count: 3, icon: Some("t:gui/ring".into()) },
            ModInventorySlot { id: "t:belt".into(), count: 1, icon: None },
        ]);
        *inventory.get_mut("t:ring", 2).unwrap() = Some(ItemStack::new("minecraft:gold_ingot", 3));
        *inventory.get_mut("t:belt", 0).unwrap() = Some(ItemStack::new("minecraft:gold_ingot", 1));
        let message = inventory.to_sync(&builtin, &dynamic).unwrap();
        let bytes = horizon_protocol::mod_inventory::encode(&message).unwrap();
        let read = horizon_protocol::mod_inventory::decode(&bytes).unwrap();
        assert_eq!(ModInventory::from_sync(&read, &builtin, &dynamic).unwrap(), inventory);
    }
}
