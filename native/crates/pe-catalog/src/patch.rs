//! The change between two JSON values, for the undo history. Storing each step's change instead
//! of the full settings keeps 200 steps of one slider at a few kilobytes; the web app keeps 200
//! full copies (GitHub #12). Arrays are compared item by item, so adding a brush stroke stores
//! that stroke, not the mask's whole stroke list.
//!
//! Unlike JSON Merge Patch (RFC 7386), a change can set any value, `null` included, so
//! `apply(old, diff(old, new)) == new` holds for every pair of JSON values.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Patch {
    /// Replace the value.
    Set(Value),
    /// Change, add or remove members of an object.
    Object {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        changes: BTreeMap<String, Patch>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
    },
    /// Resize an array to `len`, then change the listed items (new items are always listed).
    Array { len: usize, items: Vec<(usize, Patch)> },
}

/// The change from `old` to `new`; `None` when they are equal.
pub(crate) fn diff(old: &Value, new: &Value) -> Option<Patch> {
    if old == new {
        return None;
    }
    Some(match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            let changes = new
                .iter()
                .filter_map(|(key, value)| match old.get(key) {
                    Some(previous) => diff(previous, value).map(|change| (key.clone(), change)),
                    None => Some((key.clone(), Patch::Set(value.clone()))),
                })
                .collect();
            let remove = old.keys().filter(|key| !new.contains_key(*key)).cloned().collect();
            Patch::Object { changes, remove }
        }
        (Value::Array(old_items), Value::Array(new_items)) => {
            let items: Vec<(usize, Patch)> = new_items
                .iter()
                .enumerate()
                .filter_map(|(index, value)| match old_items.get(index) {
                    Some(previous) => diff(previous, value).map(|change| (index, change)),
                    None => Some((index, Patch::Set(value.clone()))),
                })
                .collect();
            // When most items are replaced outright (an insertion shifts everything), the array
            // itself is shorter. Items that are patched themselves (a mask that got a stroke)
            // and a single new item stay item changes.
            let replaced = items.iter().filter(|(_, change)| matches!(change, Patch::Set(_))).count();
            if replaced > 1 && replaced * 2 > new_items.len() {
                Patch::Set(Value::Array(new_items.clone()))
            } else {
                Patch::Array { len: new_items.len(), items }
            }
        }
        _ => Patch::Set(new.clone()),
    })
}

/// Applies a change made by [`diff`]. A change that does not fit `target` (stored data that was
/// damaged) is an error and may leave `target` partly changed.
pub(crate) fn apply(target: &mut Value, patch: Patch) -> Result<()> {
    let mismatch = || Error::Corrupt("an edit history step does not fit the step before it".into());
    match patch {
        Patch::Set(value) => *target = value,
        Patch::Object { changes, remove } => {
            let object = target.as_object_mut().ok_or_else(mismatch)?;
            for key in &remove {
                object.remove(key);
            }
            for (key, change) in changes {
                match (object.get_mut(&key), change) {
                    (Some(value), change) => apply(value, change)?,
                    (None, Patch::Set(value)) => {
                        object.insert(key, value);
                    }
                    (None, _) => return Err(mismatch()),
                }
            }
        }
        Patch::Array { len, items } => {
            let array = target.as_array_mut().ok_or_else(mismatch)?;
            // Every new slot must be set by a listed item; this also bounds the allocation.
            if len > array.len() + items.len() {
                return Err(mismatch());
            }
            array.resize(len, Value::Null);
            for (index, change) in items {
                apply(array.get_mut(index).ok_or_else(mismatch)?, change)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip(old: &Value, new: &Value) -> Option<Patch> {
        let patch = diff(old, new);
        let mut value = old.clone();
        if let Some(patch) = &patch {
            let stored: Patch = serde_json::from_str(&serde_json::to_string(patch).unwrap()).unwrap();
            assert_eq!(&stored, patch);
            apply(&mut value, stored).unwrap();
        }
        assert_eq!(&value, new);
        patch
    }

    #[test]
    fn stores_only_what_changed() {
        let old = json!({ "light": { "exposure": 0, "contrast": 10 }, "masks": [{ "strokes": [[1, 2], [3, 4]] }] });
        let new = json!({ "light": { "exposure": 0.25, "contrast": 10 }, "masks": [{ "strokes": [[1, 2], [3, 4], [5, 6]] }] });
        let patch = round_trip(&old, &new).unwrap();
        let text = serde_json::to_string(&patch).unwrap();
        assert!(!text.contains("contrast") && !text.contains("[1,2]"), "{text}");
        assert!(round_trip(&old, &old).is_none());
    }

    #[test]
    fn handles_null_removed_keys_type_changes_and_shrinking_arrays() {
        let cases = [
            (json!({ "a": 1 }), json!({ "a": null })),
            (json!({ "a": 1, "b": 2 }), json!({ "b": 2 })),
            (json!({ "a": [1, 2, 3] }), json!({ "a": { "x": 1 } })),
            (json!([1, 2, 3, 4, 5]), json!([1, 2])),
            (json!([]), json!([null])),
            (json!("text"), json!(1.5)),
            (json!({ "a": { "b": { "c": [1, { "d": true }] } } }), json!({ "a": { "b": { "c": [1, { "d": false }], "e": [] } } })),
        ];
        for (old, new) in &cases {
            round_trip(old, new);
            round_trip(new, old);
        }
    }

    /// Small deterministic generator (xorshift), so the test needs no extra crate.
    struct Random(u64);

    impl Random {
        fn next(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % bound
        }

        fn value(&mut self, depth: u32) -> Value {
            match self.next(if depth == 0 { 4 } else { 6 }) {
                0 => Value::Null,
                1 => json!(self.next(3) == 0),
                2 => json!(self.next(1000) as f64 / 7.0),
                3 => json!(format!("s{}", self.next(5))),
                4 => Value::Array((0..self.next(5)).map(|_| self.value(depth - 1)).collect()),
                _ => Value::Object((0..self.next(5)).map(|_| (format!("k{}", self.next(6)), self.value(depth - 1))).collect()),
            }
        }

        /// A copy of `value` with a few random changes deep inside.
        fn mutate(&mut self, value: &Value, depth: u32) -> Value {
            match value {
                Value::Object(map) if self.next(4) != 0 => {
                    let mut map = map.clone();
                    for (_, item) in map.iter_mut() {
                        if self.next(3) == 0 {
                            *item = self.mutate(item, depth.saturating_sub(1));
                        }
                    }
                    if self.next(3) == 0 {
                        map.insert(format!("k{}", self.next(8)), self.value(depth.saturating_sub(1)));
                    }
                    Value::Object(map)
                }
                Value::Array(items) if self.next(4) != 0 => {
                    let mut items: Vec<Value> = items.iter().map(|item| if self.next(3) == 0 { self.mutate(item, depth.saturating_sub(1)) } else { item.clone() }).collect();
                    match self.next(3) {
                        0 => items.push(self.value(depth.saturating_sub(1))),
                        1 if !items.is_empty() => {
                            items.pop();
                        }
                        _ => {}
                    }
                    Value::Array(items)
                }
                _ => self.value(depth),
            }
        }
    }

    #[test]
    fn random_values_round_trip() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for _ in 0..3000 {
            let old = random.value(4);
            let new = random.mutate(&old, 4);
            round_trip(&old, &new);
        }
    }

    #[test]
    fn damaged_patches_are_errors() {
        let empty_object = || Patch::Object { changes: BTreeMap::new(), remove: vec![] };
        let cases = [
            (json!(3), empty_object()),
            (json!([]), Patch::Array { len: 1_000_000_000, items: vec![] }),
            (json!([]), Patch::Array { len: 1, items: vec![(5, Patch::Set(json!(1)))] }),
            (json!({}), Patch::Object { changes: BTreeMap::from([("a".into(), empty_object())]), remove: vec![] }),
        ];
        for (mut target, patch) in cases {
            assert!(matches!(apply(&mut target, patch), Err(Error::Corrupt(_))));
        }
    }
}
