//! Bounded typed values for render state.
use crate::wire::{Reader, Wire, WireError, Writer};
use std::marker::PhantomData;
const MAX_ENTRIES: usize = 32;
const MAX_STRING: usize = 256;

/// A typed string key. Equal names identify the same slot across native and wasm.
#[derive(Clone, Debug, PartialEq, Eq)]
// no wire: typed keys are constructed from their shared string identifier.
pub struct RenderDataKey<T: RenderValueType> {
    id: String,
    marker: PhantomData<fn() -> T>,
}
impl<T: RenderValueType> RenderDataKey<T> {
    /// Create a key. Empty and oversized names are rejected on insertion.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            marker: PhantomData,
        }
    }
    /// The key identifier.
    pub fn id(&self) -> &str {
        &self.id
    }
}
/// A value that crosses the native/wasm boundary.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum RenderValue {
    /// Boolean.
    Bool(bool),
    /// 32-bit integer.
    I32(i32),
    /// 64-bit integer.
    I64(i64),
    /// 32-bit float.
    F32(f32),
    /// 64-bit float.
    F64(f64),
    /// UTF-8 string.
    String(String),
    /// Three-dimensional vector.
    Vec3([f32; 3]),
}
mod sealed {
    pub trait Sealed {}
}
/// The closed set of types accepted by render state data.
pub trait RenderValueType: sealed::Sealed + Sized {
    /// Convert to its wire representation.
    fn into_render_value(self) -> RenderValue;
    /// Borrow the value if its type matches.
    fn from_render_value(value: &RenderValue) -> Option<&Self>;
}
macro_rules! render_types {
    ($($ty:ty => $variant:ident),* $(,)?) => {$(
        impl sealed::Sealed for $ty {}
        impl RenderValueType for $ty {
            fn into_render_value(self) -> RenderValue { RenderValue::$variant(self) }
            fn from_render_value(value: &RenderValue) -> Option<&Self> {
                if let RenderValue::$variant(value) = value { Some(value) } else { None }
            }
        }
    )*};
}
render_types!(bool => Bool, i32 => I32, i64 => I64, f32 => F32, f64 => F64, String => String, [f32; 3] => Vec3);
/// Per-draw data. Unlike Sunrise's native pointers, bounded serializable values cross the wire,
/// making the same data available to native and wasm mods. Empty storage does not allocate.
/// At most 32 entries are accepted, with keys and string values at most 256 UTF-8 bytes long.
#[derive(Clone, Debug, Default, PartialEq)]
// no wire: handwritten Wire validates per-entry and collection limits.
pub struct RenderStateData {
    entries: Vec<(String, RenderValue)>,
}
impl RenderStateData {
    /// Whether there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Get a value when both key and type match.
    pub fn get<T: RenderValueType>(&self, key: &RenderDataKey<T>) -> Option<&T> {
        self.entries
            .iter()
            .find(|(id, _)| id == key.id())
            .and_then(|(_, v)| T::from_render_value(v))
    }
    /// Whether a value of the requested type exists.
    pub fn contains<T: RenderValueType>(&self, key: &RenderDataKey<T>) -> bool {
        self.get(key).is_some()
    }
    /// Store or replace a value. On a limit error, the state is unchanged.
    pub fn insert<T: RenderValueType>(
        &mut self,
        key: &RenderDataKey<T>,
        value: T,
    ) -> Result<(), &'static str> {
        let value = value.into_render_value();
        if key.id.is_empty() || key.id.len() > MAX_STRING {
            return Err("invalid render data key length");
        }
        if matches!(&value, RenderValue::String(s) if s.len() > MAX_STRING) {
            return Err("render data string too long");
        }
        if let Some((_, old)) = self.entries.iter_mut().find(|(id, _)| id == key.id()) {
            *old = value;
            return Ok(());
        }
        if self.entries.len() == MAX_ENTRIES {
            return Err("too many render data entries");
        }
        self.entries.push((key.id.clone(), value));
        Ok(())
    }
    /// Remove a value of the matching type.
    pub fn remove<T: RenderValueType>(&mut self, key: &RenderDataKey<T>) -> bool {
        if let Some(i) = self
            .entries
            .iter()
            .position(|(id, v)| id == key.id() && T::from_render_value(v).is_some())
        {
            self.entries.remove(i);
            true
        } else {
            false
        }
    }
}
impl Wire for RenderStateData {
    const LAYOUT_SEED: u64 = crate::wire::layout_name("RenderStateData");
    const MIN: usize = 4;
    fn layout(visiting: &mut Vec<&'static str>) -> u64 {
        crate::wire::layout_mix(
            Self::LAYOUT_SEED,
            <Vec<(String, RenderValue)> as Wire>::layout(visiting),
        )
    }
    fn put(&self, out: &mut Writer) {
        self.entries.put(out);
    }
    fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
        let entries: Vec<(String, RenderValue)> =
            input.bounded(32 * (256 * 2 + 16) + 4, |r| r.take())?;
        if entries.len() > MAX_ENTRIES
            || entries.iter().any(|(key, value)| {
                key.is_empty()
                    || key.len() > MAX_STRING
                    || matches!(value, RenderValue::String(s) if s.len() > MAX_STRING)
            })
        {
            return Err(WireError::Invalid("render data limits"));
        }
        for (i, (key, _)) in entries.iter().enumerate() {
            if entries[..i].iter().any(|(other, _)| other == key) {
                return Err(WireError::Invalid("duplicate render data key"));
            }
        }
        Ok(Self { entries })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_values_and_limits() {
        let mut data = RenderStateData::default();
        let key = RenderDataKey::<i32>::new("test:value");
        data.insert(&key, 42).unwrap();
        assert_eq!(data.get(&key), Some(&42));
        assert_eq!(data.get(&RenderDataKey::<bool>::new("test:value")), None);
        data.insert(&key, 43).unwrap();
        for i in 0..31 {
            data.insert(&RenderDataKey::new(format!("test:{i}")), true)
                .unwrap();
        }
        assert!(
            data.insert(&RenderDataKey::new("test:overflow"), true)
                .is_err()
        );
        assert!(
            data.insert(&RenderDataKey::new("x".repeat(257)), true)
                .is_err()
        );
        assert!(
            data.insert(&RenderDataKey::new("test:value"), "x".repeat(257))
                .is_err()
        );
        assert_eq!(data.get(&key), Some(&43));
        assert!(data.remove(&key));
        assert!(!data.contains(&key));
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    #[test]
    fn wire_round_trip_and_rejects_bad_entries() {
        let mut data = RenderStateData::default();
        let key = RenderDataKey::new("mod:name");
        data.insert(&key, "hello".to_owned()).unwrap();
        let mut writer = Writer::new();
        data.put(&mut writer);
        let bytes = writer.into_bytes();
        let decoded = RenderStateData::take(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(decoded.get(&key).map(String::as_str), Some("hello"));
        let mut writer = Writer::new();
        vec![("mod:name".to_owned(), RenderValue::String("x".repeat(257)))].put(&mut writer);
        assert!(RenderStateData::take(&mut Reader::new(&writer.into_bytes())).is_err());
        let mut writer = Writer::new();
        vec![("mod:name".to_owned(), RenderValue::Bool(true)); 33].put(&mut writer);
        assert!(RenderStateData::take(&mut Reader::new(&writer.into_bytes())).is_err());
    }
}

impl crate::EntityRenderState {
    /// Attach a bounded value to this frame, returning an error if a limit is exceeded.
    pub fn set_render_data<T: RenderValueType>(
        &mut self,
        key: &RenderDataKey<T>,
        value: T,
    ) -> Result<(), &'static str> {
        self.render_data.insert(key, value)
    }

    /// Read the value for this key and type, if present.
    pub fn render_data<T: RenderValueType>(&self, key: &RenderDataKey<T>) -> Option<&T> {
        self.render_data.get(key)
    }
}

#[cfg(test)]
mod entity_state_tests {
    use super::*;
    #[test]
    fn values_stay_with_their_entity_and_clone() {
        let make = || {
            crate::__private::built::EntityRenderState {
                id: 1,
                partial: 0.0,
                age: 0.0,
                yaw: 0.0,
                pitch: 0.0,
                living: None,
                render_data: RenderStateData::default(),
            }
            .into()
        };
        let mut state: crate::EntityRenderState = make();
        let other: crate::EntityRenderState = make();
        let key = RenderDataKey::new("test:entity");
        state.set_render_data(&key, 3_i32).unwrap();
        assert_eq!(state.render_data(&key), Some(&3));
        assert_eq!(state.clone().render_data(&key), Some(&3));
        assert_eq!(other.render_data(&key), None);
    }
}

/// A native modifier that enriches one extracted entity state before rendering.
/// Values stored in the state are also visible to wasm renderers and layers.
pub trait EntityRenderStateModifier: Send + Sync + 'static {
    /// Read the client and optional live entity, then attach owned values for this draw.
    fn modify(
        &self,
        host: &dyn crate::ClientHost,
        entity: Option<crate::EntityRef>,
        state: &mut crate::EntityRenderState,
    );
}

/// Registrations made by `register_render_state_modifiers`.
pub trait RenderStateModifiers {
    /// Add a modifier for an entity type or player model, in registration order.
    /// `minecraft:player` must be registered using a player model target instead.
    fn register(
        &mut self,
        target: crate::LayerTarget,
        modifier: std::sync::Arc<dyn EntityRenderStateModifier>,
    ) -> Result<(), String>;
}

// no wire: registration holds native callbacks, never serialized.
/// Collects modifiers during client startup.
#[derive(Default)]
pub struct RenderStateModifierRegistry {
    modifiers: Vec<(
        crate::LayerTarget,
        std::sync::Arc<dyn EntityRenderStateModifier>,
    )>,
}
impl RenderStateModifiers for RenderStateModifierRegistry {
    fn register(
        &mut self,
        target: crate::LayerTarget,
        modifier: std::sync::Arc<dyn EntityRenderStateModifier>,
    ) -> Result<(), String> {
        if matches!(&target, crate::LayerTarget::Entity(id) if id == "minecraft:player") {
            return Err("register player modifiers by player model".into());
        }
        self.modifiers.push((target, modifier));
        Ok(())
    }
}
impl RenderStateModifierRegistry {
    /// Return the registrations in their original order.
    pub fn into_modifiers(
        self,
    ) -> Vec<(
        crate::LayerTarget,
        std::sync::Arc<dyn EntityRenderStateModifier>,
    )> {
        self.modifiers
    }
}
