//! Cutting a JSON value to a byte budget, for the two who read a tool's output.
//!
//! The model is told where something was cut ([`clip_for_model`]): the marker is part of what it
//! reads. A view is given data ([`clip_for_view`]): it is shortened and never written into — that it
//! was cut is said beside it.

use std::collections::HashMap;

use serde_json::{Map, Value};

/// The most a view is given of one call, in bytes of JSON: its display, or the output or the error
/// where the tool gives none. A longer one is cut and said to be (PROTOCOL.md §3.4 `clipped`), so a
/// display that must reach the view whole is written to fit. Nothing the model reads is ever cut by
/// it.
pub const MAX_DISPLAY_BYTES: usize = 16 * 1024;

/// `value` as a view is given it, and whether anything was cut: lists and texts are shortened from
/// their end, then members left out, until the whole fits [`MAX_DISPLAY_BYTES`] serialized.
pub(crate) fn clip_for_view(value: &Value) -> (Value, bool) {
    if json_len(value) <= MAX_DISPLAY_BYTES {
        return (value.clone(), false);
    }
    // Only a scalar can fail to fit once cut, and none is this long.
    (
        shorten(value, MAX_DISPLAY_BYTES).unwrap_or(Value::Null),
        true,
    )
}

/// `value` within `budget` serialized bytes, or `None` where not even its shortest form fits.
fn shorten(value: &Value, budget: usize) -> Option<Value> {
    if json_len(value) <= budget {
        return Some(value.clone());
    }
    match value {
        Value::String(text) => shorten_text(text, budget).map(Value::String),
        Value::Array(items) => shorten_list(items, budget).map(Value::Array),
        Value::Object(members) => shorten_members(members, budget).map(Value::Object),
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
    }
}

/// The longest head of `text` within `budget` bytes, quoted and escaped.
fn shorten_text(text: &str, budget: usize) -> Option<String> {
    let mut room = budget.checked_sub(2)?;
    let mut end = 0;
    for character in text.chars() {
        let Some(left) = room.checked_sub(escaped_len(character)) else {
            break;
        };
        room = left;
        end += character.len_utf8();
    }
    Some(text[..end].to_owned())
}

/// The bytes a character takes inside a JSON string, as `serde_json` writes it.
fn escaped_len(character: char) -> usize {
    match character {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        other => other.len_utf8(),
    }
}

/// The longest head of `items` within `budget` bytes. The items kept are whole; a first one that
/// does not fit by itself is shortened, so a list of one long item still shows it.
fn shorten_list(items: &[Value], budget: usize) -> Option<Vec<Value>> {
    let mut room = budget.checked_sub(2)?;
    let mut kept = Vec::new();
    for item in items {
        let cost = json_len(item) + usize::from(!kept.is_empty());
        let Some(left) = room.checked_sub(cost) else {
            break;
        };
        room = left;
        kept.push(item.clone());
    }
    if kept.is_empty()
        && let Some(first) = items.first().and_then(|first| shorten(first, room))
    {
        kept.push(first);
    }
    Some(kept)
}

/// `members` within `budget` bytes: the short ones whole, the room left shared among the long
/// ones, and the last ones left out where even that does not fit.
fn shorten_members(members: &Map<String, Value>, budget: usize) -> Option<Map<String, Value>> {
    let mut room = budget.checked_sub(2)?;
    let mut kept: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in members {
        // The key, its colon, the comma after the member, and the shortest form of the value.
        let Some(left) = room.checked_sub(text_len(key) + 2 + shortest_len(value)) else {
            break;
        };
        room = left;
        kept.push((key, value));
    }
    // What each value may take beyond its shortest form: the least greedy are served first, so what
    // they leave goes to the rest.
    let mut wants: Vec<(&String, usize)> = kept
        .iter()
        .map(|(key, value)| (*key, json_len(value) - shortest_len(value)))
        .collect();
    wants.sort_by_key(|(_, want)| *want);
    let mut shares = HashMap::new();
    let mut waiting = wants.len();
    for (key, want) in wants {
        let share = want.min(room / waiting);
        waiting -= 1;
        room -= share;
        shares.insert(key, share);
    }
    Some(
        kept.into_iter()
            .filter_map(|(key, value)| {
                let shortened = shorten(value, shortest_len(value) + shares[key])?;
                Some((key.clone(), shortened))
            })
            .collect(),
    )
}

/// The bytes the shortest form of `value` takes: an empty text, list, or object — or the whole of a
/// scalar, which has no shorter one.
fn shortest_len(value: &Value) -> usize {
    match value {
        Value::String(_) | Value::Array(_) | Value::Object(_) => 2,
        Value::Null | Value::Bool(_) | Value::Number(_) => json_len(value),
    }
}

/// The bytes `value` takes as compact JSON.
pub(crate) fn json_len(value: &Value) -> usize {
    value.to_string().len()
}

/// The bytes `text` takes as a JSON string.
fn text_len(text: &str) -> usize {
    text.chars().map(escaped_len).sum::<usize>() + 2
}

/// Clip a JSON value toward `budget` serialized bytes for a model to read: a string collapses to a
/// head slice plus a marker; an array keeps as many head elements as fit plus a marker element; an
/// object keeps its keys, sharing the budget, and drops only trailing keys (with a marker key)
/// when the keys alone overflow. Adherence is approximate — "valid JSON, shape kept" is the
/// guarantee.
pub(crate) fn clip_for_model(value: Value, budget: usize) -> Value {
    if json_len(&value) <= budget {
        return value;
    }
    match value {
        Value::String(text) => Value::String(clip_text_for_model(&text, budget)),
        Value::Array(items) => {
            let total = items.len();
            let mut kept: Vec<Value> = Vec::new();
            let mut used = 2;
            for item in items {
                let remaining = budget.saturating_sub(used);
                let clipped = clip_for_model(item, remaining.max(64));
                let cost = json_len(&clipped) + 1;
                if used + cost > budget && !kept.is_empty() {
                    break;
                }
                used += cost;
                kept.push(clipped);
            }
            let dropped = total - kept.len();
            if dropped > 0 {
                kept.push(Value::String(format!("…[+{dropped} of {total} items]")));
            }
            Value::Array(kept)
        }
        Value::Object(map) => {
            let share = (budget / map.len().max(1)).max(128);
            let mut kept = serde_json::Map::new();
            let mut used = 2;
            let mut dropped = 0;
            for (key, child) in map {
                let remaining = budget.saturating_sub(used);
                if remaining <= key.len() + 48 && !kept.is_empty() {
                    dropped += 1;
                    continue;
                }
                let clipped = clip_for_model(child, share.min(remaining).max(64));
                used += key.len() + json_len(&clipped) + 4;
                kept.insert(key, clipped);
            }
            if dropped > 0 {
                kept.insert(
                    "…".to_owned(),
                    Value::String(format!("[+{dropped} keys clipped]")),
                );
            }
            Value::Object(kept)
        }
        scalar => scalar,
    }
}

/// Clip a string to a head slice of at most `budget` bytes (never splitting a code point), marking
/// the cut with the original character count. Measured in bytes — the unit of the budget — so a
/// CJK payload is not overshot threefold.
fn clip_text_for_model(text: &str, budget: usize) -> String {
    let total = text.chars().count();
    let mut end = budget.saturating_sub(32).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[clipped {total} chars]", &text[..end])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_fits_is_given_whole() {
        for value in [json!(null), json!({"ok": true}), json!("你好")] {
            assert_eq!(clip_for_view(&value), (value, false));
        }
    }

    #[test]
    fn a_long_list_is_cut_to_whole_items_beside_the_short_members() {
        let rows: Vec<Value> = (0..5_000)
            .map(|index| json!({"id": index, "name": "x".repeat(20)}))
            .collect();
        let (clipped, cut) = clip_for_view(&json!({"total": 5_000, "rows": rows, "next": "p2"}));
        assert!(cut);
        assert_eq!(clipped["total"], 5_000);
        assert_eq!(clipped["next"], "p2");
        let kept = clipped["rows"].as_array().unwrap();
        assert!(kept.len() > 300);
        assert_eq!(kept.as_slice(), &rows[..kept.len()]);
    }

    #[test]
    fn a_long_text_is_cut_and_nothing_written_into_it() {
        let text = "你\n".repeat(20_000);
        let (clipped, cut) = clip_for_view(&json!(text));
        assert!(cut);
        assert!(text.starts_with(clipped.as_str().unwrap()));
        assert!(json_len(&clipped) > MAX_DISPLAY_BYTES - 8);
        // A list of one long item shows the head of it.
        let (clipped, _) = clip_for_view(&json!([{"body": text}]));
        assert!(text.starts_with(clipped[0]["body"].as_str().unwrap()));
    }

    #[test]
    fn members_are_left_out_where_their_names_alone_are_too_long() {
        let members: Map<String, Value> = (0..5_000)
            .map(|index| (format!("member_{index}"), json!(index)))
            .collect();
        let (clipped, cut) = clip_for_view(&Value::Object(members.clone()));
        assert!(cut);
        let kept = clipped.as_object().unwrap();
        assert!(kept.len() > 500);
        assert!(kept.iter().all(|(key, value)| members[key] == *value));
    }

    #[test]
    fn a_shortened_value_fits_whatever_the_budget() {
        let nested = json!({
            "\"quoted\"": "line\nbreak\u{1}",
            "numbers": [1, 2.5, -3, 18_446_744_073_709_551_615u64],
            "deep": {"rows": [{"text": "你好，世界", "flag": true}, [], {}, null]},
            "": "",
            "last": 1_234_567_890,
        });
        for value in [
            nested.clone(),
            json!([nested]),
            json!("a\"b\\c\t你"),
            json!([]),
        ] {
            for budget in 0..json_len(&value) {
                if let Some(shortened) = shorten(&value, budget) {
                    assert!(json_len(&shortened) <= budget, "{budget}: {shortened}");
                }
            }
        }
    }

    #[test]
    fn the_model_is_told_what_was_cut() {
        let rows: Vec<Value> = (0..5_000).map(|index| json!({"id": index})).collect();
        let clipped = clip_for_model(json!({"rows": rows}), 2_048);
        assert!(json_len(&clipped) <= 2_048 + 256);
        let last = clipped["rows"].as_array().unwrap().last().unwrap();
        assert!(last.as_str().unwrap().contains("items"));
        let clipped = clip_for_model(json!("你".repeat(20_000)), 2_048);
        assert!(clipped.as_str().unwrap().contains("clipped 20000 chars"));
    }
}
