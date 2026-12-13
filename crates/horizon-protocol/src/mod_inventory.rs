//! Clientbound state of the player's mod inventory.
//!
//! After the ordered slot definitions, one `item::Slot` follows for each visible
//! slot in menu order. This is the same optional item-stack codec used by
//! container packets, including registry ids and component patches; the caller
//! supplies stacks in that wire representation.
use crate::{
    Error, Result,
    buf::{Codec, Reader, Writer},
    item::{Slot as ItemSlot, Stack},
};

pub const CHANNEL: &str = "horizon:mod_inventory";
pub const MAX_SLOT_TYPES: usize = 256;
pub const MAX_SLOTS_PER_TYPE: usize = 64;
pub const MAX_STACKS: usize = 1024;
pub const MAX_STRING_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub id: String,
    pub count: usize,
    pub icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub slots: Vec<Slot>,
    /// One stack per visible slot, in definition and then index order.
    pub stacks: Vec<Option<Stack>>,
}

fn check_limit(n: usize, max: usize) -> Result<()> {
    if n > max {
        return Err(Error::new(format!("{n} elements is more than allowed {max}")));
    }
    Ok(())
}

/// Checks the definitions before allocating the stack list.
pub fn validate_slots(slots: &[Slot]) -> Result<usize> {
    check_limit(slots.len(), MAX_SLOT_TYPES)?;
    let mut total = 0;
    for slot in slots {
        check_limit(slot.id.len(), MAX_STRING_BYTES)?;
        check_limit(slot.count, MAX_SLOTS_PER_TYPE)?;
        total += slot.count;
        if total > MAX_STACKS {
            return Err(Error::new("mod inventory: too many stacks"));
        }
        if let Some(icon) = &slot.icon {
            check_limit(icon.len(), MAX_STRING_BYTES)?;
        }
    }
    Ok(total)
}

/// Encodes a message, rejecting invalid slot definitions or stack counts.
pub fn encode(message: &Message) -> Result<Vec<u8>> {
    let total = validate_slots(&message.slots)?;
    if total != message.stacks.len() {
        return Err(Error::new("mod inventory: stack count does not match slots"));
    }
    let mut w = Writer::new();
    w.varint(message.slots.len() as i32);
    for slot in &message.slots {
        w.string(&slot.id);
        w.varint(slot.count as i32);
        w.bool(slot.icon.is_some());
        if let Some(icon) = &slot.icon {
            w.string(icon);
        }
    }
    for stack in &message.stacks {
        ItemSlot::write(stack, &mut w);
    }
    Ok(w.data)
}

fn read_string(r: &mut Reader<'_>) -> Result<String> {
    let len = r.count(MAX_STRING_BYTES)?;
    let bytes = r.bytes(len)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| Error::new("mod inventory: invalid UTF-8"))
}

/// Decodes a complete payload, rejecting excess slots, strings, and trailing bytes.
pub fn decode(data: &[u8]) -> Result<Message> {
    let mut r = Reader::new(data);
    let n = r.count(MAX_SLOT_TYPES)?;
    let mut slots = Vec::with_capacity(n);
    let mut total = 0usize;
    for _ in 0..n {
        let id = read_string(&mut r)?;
        let count = r.count(MAX_SLOTS_PER_TYPE)?;
        total += count;
        if total > MAX_STACKS {
            return Err(Error::new("mod inventory: too many stacks"));
        }
        let icon = match r.u8()? {
            0 => None,
            1 => Some(read_string(&mut r)?),
            _ => return Err(Error::new("mod inventory: invalid icon flag")),
        };
        slots.push(Slot { id, count, icon });
    }
    let mut stacks = Vec::with_capacity(total);
    for _ in 0..total {
        stacks.push(ItemSlot::read(&mut r)?);
    }
    if r.remaining() != 0 {
        return Err(Error::new("mod inventory: trailing bytes"));
    }
    Ok(Message { slots, stacks })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Message {
        Message {
            slots: vec![
                Slot { id: "t:ring".into(), count: 2, icon: Some("t:gui/ring".into()) },
                Slot { id: "t:belt".into(), count: 1, icon: None },
            ],
            stacks: vec![None, Some(Stack::new(42, 3)), Some(Stack::new(7, 1))],
        }
    }

    #[test]
    fn round_trip_and_complete_input() {
        let message = sample();
        let bytes = encode(&message).unwrap();
        assert_eq!(decode(&bytes).unwrap(), message);
        for end in 0..bytes.len() {
            assert!(decode(&bytes[..end]).is_err(), "cut at {end}");
        }
        let mut extra = bytes;
        extra.push(0);
        assert!(decode(&extra).is_err());
    }

    #[test]
    fn encode_rejects_each_limit_and_mismatched_stacks() {
        let slot = Slot { id: "x".into(), count: 0, icon: None };
        let message = |slots, stacks| Message { slots, stacks };
        assert!(encode(&message(vec![slot.clone(); 257], vec![])).is_err());
        assert!(encode(&message(vec![Slot { count: 65, ..slot.clone() }], vec![])).is_err());
        assert!(encode(&message(vec![Slot { count: 64, ..slot.clone() }; 17], vec![])).is_err());
        assert!(encode(&message(vec![Slot { id: "x".repeat(257), ..slot.clone() }], vec![])).is_err());
        assert!(encode(&message(vec![Slot { icon: Some("x".repeat(257)), ..slot.clone() }], vec![])).is_err());
        assert!(encode(&message(vec![Slot { count: 1, ..slot.clone() }], vec![])).is_err());
        assert!(encode(&message(vec![slot], vec![None])).is_err());
    }

    #[test]
    fn limits_are_enforced_on_untrusted_payloads() {
        let mut w = Writer::new();
        w.varint(257);
        assert!(decode(&w.data).is_err());
        let mut w = Writer::new();
        w.varint(1); w.string("x"); w.varint(65);
        assert!(decode(&w.data).is_err());
        let mut w = Writer::new();
        w.varint(17);
        for _ in 0..17 { w.string("x"); w.varint(64); w.bool(false); }
        assert!(decode(&w.data).is_err());
        for icon in [false, true] {
            let mut w = Writer::new();
            w.varint(1);
            let long = "a".repeat(257);
            w.string(if icon { "x" } else { &long });
            w.varint(0); w.bool(icon);
            if icon { w.string(&long); }
            assert!(decode(&w.data).is_err());
        }
    }
}
