//! A map's (and a struct's) fields, and the key type they are held under.

use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::{Deref, DerefMut, Index};

use indexmap::map as im;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smol_str::SmolStr;

use crate::ast::Value;

/// A field's name, or a map's key. One of up to 23 bytes is held in the key
/// itself, so copying a record allocates nothing for its names; a longer
/// one is shared by its copies. Compares, hashes and prints as the string.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Key(SmolStr);

impl Key {
    #[inline]
    pub fn new(name: &str) -> Self {
        Key(SmolStr::new(name))
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

// as `str` hashes, which `Borrow<str>` promises
impl Hash for Key {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state)
    }
}

impl Deref for Key {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Key {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for Key {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl From<&str> for Key {
    #[inline]
    fn from(s: &str) -> Self {
        Key::new(s)
    }
}

impl From<String> for Key {
    #[inline]
    fn from(s: String) -> Self {
        Key(SmolStr::from(s))
    }
}

impl From<&String> for Key {
    #[inline]
    fn from(s: &String) -> Self {
        Key::new(s)
    }
}

impl From<&Key> for Key {
    #[inline]
    fn from(s: &Key) -> Self {
        s.clone()
    }
}

// not through `Display`, whose formatting costs several times the copy
impl From<&Key> for String {
    #[inline]
    fn from(k: &Key) -> String {
        k.as_str().to_owned()
    }
}

impl From<Key> for String {
    #[inline]
    fn from(k: Key) -> String {
        String::from(&k)
    }
}

impl PartialEq<str> for Key {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Key {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for Key {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<Key> for str {
    fn eq(&self, other: &Key) -> bool {
        self == other.as_str()
    }
}

impl PartialEq<Key> for &str {
    fn eq(&self, other: &Key) -> bool {
        *self == other.as_str()
    }
}

impl PartialEq<Key> for String {
    fn eq(&self, other: &Key) -> bool {
        self == other.as_str()
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Key::from)
    }
}

type Fields = indexmap::IndexMap<Key, Value, rustc_hash::FxBuildHasher>;

/// A map's (and a struct's) fields: string keys under FxHash, as the
/// VM's maps are (`ovm::value::OvmMap`), in the order each key was first
/// set — iteration, `map_keys`, printing and JSON follow it (a Python
/// dict's, a JavaScript object's order); equality ignores it. A
/// program's maps are never an attacker's hash-flooding surface, and a
/// lookup spent most of its time in SipHash; one hasher on both tiers
/// also keeps a map crossing between them from changing its cost.
///
/// An `IndexMap` in all but its keys: they are asked for by any kind of
/// string, and written from any.
#[derive(Clone, Default, PartialEq)]
pub struct ValueMap(Fields);

impl ValueMap {
    pub fn new() -> Self {
        ValueMap::default()
    }

    pub fn with_capacity(n: usize) -> Self {
        ValueMap(Fields::with_capacity_and_hasher(n, Default::default()))
    }

    pub fn with_capacity_and_hasher(n: usize, hasher: rustc_hash::FxBuildHasher) -> Self {
        ValueMap(Fields::with_capacity_and_hasher(n, hasher))
    }

    #[inline]
    pub fn get<Q: AsRef<str> + ?Sized>(&self, key: &Q) -> Option<&Value> {
        self.0.get(key.as_ref())
    }

    #[inline]
    pub fn get_mut<Q: AsRef<str> + ?Sized>(&mut self, key: &Q) -> Option<&mut Value> {
        self.0.get_mut(key.as_ref())
    }

    #[inline]
    pub fn contains_key<Q: AsRef<str> + ?Sized>(&self, key: &Q) -> bool {
        self.0.contains_key(key.as_ref())
    }

    #[inline]
    pub fn get_index_of<Q: AsRef<str> + ?Sized>(&self, key: &Q) -> Option<usize> {
        self.0.get_index_of(key.as_ref())
    }

    #[inline]
    pub fn get_full<Q: AsRef<str> + ?Sized>(&self, key: &Q) -> Option<(usize, &Key, &Value)> {
        self.0.get_full(key.as_ref())
    }

    #[inline]
    pub fn get_key_value<Q: AsRef<str> + ?Sized>(&self, key: &Q) -> Option<(&Key, &Value)> {
        self.0.get_key_value(key.as_ref())
    }

    #[inline]
    pub fn insert(&mut self, key: impl Into<Key>, value: Value) -> Option<Value> {
        self.0.insert(key.into(), value)
    }

    #[inline]
    pub fn entry(&mut self, key: impl Into<Key>) -> im::Entry<'_, Key, Value> {
        self.0.entry(key.into())
    }

    pub fn shift_remove<Q: AsRef<str> + ?Sized>(&mut self, key: &Q) -> Option<Value> {
        self.0.shift_remove(key.as_ref())
    }

    pub fn swap_remove<Q: AsRef<str> + ?Sized>(&mut self, key: &Q) -> Option<Value> {
        self.0.swap_remove(key.as_ref())
    }

    pub fn into_keys(self) -> im::IntoKeys<Key, Value> {
        self.0.into_keys()
    }

    pub fn into_values(self) -> im::IntoValues<Key, Value> {
        self.0.into_values()
    }
}

impl Deref for ValueMap {
    type Target = Fields;
    #[inline]
    fn deref(&self) -> &Fields {
        &self.0
    }
}

impl DerefMut for ValueMap {
    #[inline]
    fn deref_mut(&mut self) -> &mut Fields {
        &mut self.0
    }
}

impl<Q: AsRef<str> + ?Sized> Index<&Q> for ValueMap {
    type Output = Value;
    fn index(&self, key: &Q) -> &Value {
        self.get(key).expect("no field of that name")
    }
}

impl fmt::Debug for ValueMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl<K: Into<Key>> FromIterator<(K, Value)> for ValueMap {
    fn from_iter<I: IntoIterator<Item = (K, Value)>>(items: I) -> Self {
        ValueMap(items.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
}

impl<K: Into<Key>, const N: usize> From<[(K, Value); N]> for ValueMap {
    fn from(items: [(K, Value); N]) -> Self {
        items.into_iter().collect()
    }
}

impl<K: Into<Key>> Extend<(K, Value)> for ValueMap {
    fn extend<I: IntoIterator<Item = (K, Value)>>(&mut self, items: I) {
        self.0.extend(items.into_iter().map(|(k, v)| (k.into(), v)))
    }
}

impl IntoIterator for ValueMap {
    type Item = (Key, Value);
    type IntoIter = im::IntoIter<Key, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a ValueMap {
    type Item = (&'a Key, &'a Value);
    type IntoIter = im::Iter<'a, Key, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'a> IntoIterator for &'a mut ValueMap {
    type Item = (&'a Key, &'a mut Value);
    type IntoIter = im::IterMut<'a, Key, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}

impl Serialize for ValueMap {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de> Deserialize<'de> for ValueMap {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Fields::deserialize(d).map(ValueMap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;

    const LONG: &str = "a_name_of_more_than_twenty_three_bytes";

    fn hash_of(x: impl Hash) -> u64 {
        let mut h = DefaultHasher::new();
        x.hash(&mut h);
        h.finish()
    }

    #[test]
    fn a_key_is_its_string_at_every_length() {
        for n in 0..64 {
            let text = "é".repeat(n / 2) + &"x".repeat(n % 2);
            let key = Key::from(text.clone());
            assert_eq!(key, text);
            assert_eq!(key, Key::new(&text));
            assert_eq!(hash_of(&key), hash_of(&text));
            assert_eq!(String::from(&key), text);
            assert_eq!(format!("{key} {key:?}"), format!("{text} {text:?}"));
        }
        assert!(Key::new("a") < Key::new(LONG) && Key::new(LONG) < Key::new("b"));
    }

    #[test]
    fn a_map_finds_and_orders_short_and_long_keys() {
        let mut m = ValueMap::default();
        for (i, k) in ["z", LONG, "a"].into_iter().enumerate() {
            m.insert(k, Value::Integer(i as i64));
        }
        m.insert(String::from("z"), Value::Integer(9));
        let keys: Vec<&str> = m.keys().map(Key::as_str).collect();
        assert_eq!(keys, ["z", LONG, "a"]);
        assert_eq!(m.get("z"), Some(&Value::Integer(9)));
        assert_eq!(m.get(&String::from(LONG)), Some(&Value::Integer(1)));
        assert!(m.contains_key(&Key::new("a")) && !m.contains_key("b"));

        // equality ignores order
        let other: ValueMap = [("a", 2), (LONG, 1), ("z", 9)]
            .map(|(k, i)| (k, Value::Integer(i)))
            .into();
        assert_eq!(m, other);

        assert_eq!(m.shift_remove(LONG), Some(Value::Integer(1)));
        assert_eq!(m.keys().map(Key::as_str).collect::<Vec<_>>(), ["z", "a"]);
    }

    #[test]
    fn a_map_is_written_and_read_as_an_object() {
        let m: ValueMap = [("b", 1), (LONG, 2)]
            .map(|(k, i)| (k, Value::Integer(i)))
            .into();
        let text = serde_json::to_string(&m).unwrap();
        assert!(text.starts_with("{\"b\":") && text.contains(LONG));
        assert_eq!(serde_json::from_str::<ValueMap>(&text).unwrap(), m);
    }
}
