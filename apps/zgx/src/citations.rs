use std::collections::HashMap;

use serde_json::Value as Json;
use zgx::{
    scene::{NodeKind, Rect},
    widgets::WeakUi,
};
use zgx_script::{ScriptHost, Value};

const HIT_SLOP_X: f32 = 3.0;
const HIT_SLOP_Y: f32 = 3.0;

pub fn install(host: &ScriptHost, ui: WeakUi) {
    let ui_hit = ui.clone();
    host.function("citations.hit_test", move |arg| {
        let Some(ui) = ui_hit.upgrade() else {
            return Value::Nil;
        };
        let x = arg.field("x").and_then(Value::as_f64).unwrap_or(0.) as f32;
        let y = arg.field("y").and_then(Value::as_f64).unwrap_or(0.) as f32;
        let Some(Value::List(ranges)) = arg.field("ranges") else {
            return Value::Nil;
        };
        if ranges.is_empty() {
            return Value::Nil;
        }
        let scene = ui.scene.borrow();
        let hits = scene.hit_test_all(x, y);
        let Some((node_id, rich)) = hits.into_iter().find_map(|id| match scene.kind(id) {
            NodeKind::RichText { text } => Some((id, text.clone())),
            _ => None,
        }) else {
            return Value::Nil;
        };
        let bounds = scene.bounds(node_id);
        let (lx, ly) = scene.local_point(node_id, x, y);
        let shaped = scene.shape_rich_text(&rich, Some(bounds.width.max(1.0)));
        let text_len = rich.text().len();

        for item in ranges.iter() {
            let Some(id) = item.field("id").and_then(value_str) else {
                continue;
            };
            let start = item.field("start").and_then(Value::as_f64).unwrap_or(0.) as usize;
            let finish = item.field("finish").and_then(Value::as_f64).unwrap_or(0.) as usize;
            if start >= finish || finish > text_len {
                continue;
            }
            let span_rects = shaped.selection(start..finish);
            let matched = span_rects.iter().find(|r| {
                lx >= r.x - HIT_SLOP_X
                    && lx <= r.x + r.width + HIT_SLOP_X
                    && ly >= r.y - HIT_SLOP_Y
                    && ly <= r.y + r.height + HIT_SLOP_Y
            });
            let Some(rect) = matched else {
                continue;
            };
            let s_start = item
                .field("sentence_start")
                .and_then(Value::as_f64)
                .map(|n| (n as usize).min(text_len))
                .unwrap_or(0);
            let s_end = item
                .field("sentence_end")
                .and_then(Value::as_f64)
                .map(|n| (n as usize).min(text_len))
                .unwrap_or(text_len);
            let sentence_rects: Vec<Value> = if s_start < s_end {
                shaped
                    .selection(s_start..s_end)
                    .into_iter()
                    .map(rect_value)
                    .collect()
            } else {
                Vec::new()
            };
            return Value::record([
                ("id", Value::from(id.as_str())),
                ("x", Value::Num((bounds.x + rect.x) as f64)),
                ("y", Value::Num((bounds.y + rect.y) as f64)),
                ("w", Value::Num(rect.width as f64)),
                ("h", Value::Num(rect.height as f64)),
                ("local_x", Value::Num(rect.x as f64)),
                ("local_y", Value::Num(rect.y as f64)),
                ("node_x", Value::Num(bounds.x as f64)),
                ("node_y", Value::Num(bounds.y as f64)),
                ("node_w", Value::Num(bounds.width as f64)),
                ("node_h", Value::Num(bounds.height as f64)),
                ("sentence", Value::List(sentence_rects.into())),
            ]);
        }
        Value::Nil
    });
}

fn rect_value(r: Rect) -> Value {
    Value::record([
        ("x", Value::Num(r.x as f64)),
        ("y", Value::Num(r.y as f64)),
        ("w", Value::Num(r.width as f64)),
        ("h", Value::Num(r.height as f64)),
    ])
}

fn value_str(v: &Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

/// Group persisted (or fallback-grounded) citations on a transcript entry by `part_id`.
pub(crate) fn by_part(entry: &Json) -> HashMap<String, Value> {
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    if let Some(list) = entry["citations"].as_array()
        && !list.is_empty()
    {
        for item in list {
            let Some(part_id) = item["partId"].as_str() else {
                continue;
            };
            grouped
                .entry(part_id.to_owned())
                .or_default()
                .push(crate::plugins::json_value(item));
        }
    } else if entry["status"].as_str() != Some("streaming")
        && let Some(parts) = entry["parts"].as_array()
    {
        // Lightweight deterministic fallback for older historical messages that
        // predate persisted engine citations.
        if let Some(fallback) = ground_entry_fallback(parts) {
            for c in fallback {
                if let Ok(json) = serde_json::to_value(&c) {
                    grouped
                        .entry(c.part_id.clone())
                        .or_default()
                        .push(crate::plugins::json_value(&json));
                }
            }
        }
    }
    grouped
        .into_iter()
        .map(|(k, v)| (k, Value::List(v.into())))
        .collect()
}

fn ground_entry_fallback(parts: &[Json]) -> Option<Vec<zeronium_proto::ClaimCitation>> {
    struct OwnedTool {
        id: String,
        call: zeronium_proto::ToolCall,
        output: Option<String>,
        diff: Option<zeronium_proto::ToolDiff>,
        additions: Option<u64>,
        deletions: Option<u64>,
        is_error: bool,
        exit_code: Option<i32>,
    }
    let mut owned = Vec::new();
    for part in parts {
        if part["kind"].as_str() != Some("tool") {
            continue;
        }
        let Some(id) = part["id"].as_str() else {
            continue;
        };
        let Ok(call) = serde_json::from_value::<zeronium_proto::ToolCall>(part["call"].clone())
        else {
            continue;
        };
        let diff = part["diff"]
            .is_object()
            .then(|| serde_json::from_value::<zeronium_proto::ToolDiff>(part["diff"].clone()).ok())
            .flatten();
        let (additions, deletions) = part["diffStats"]
            .as_array()
            .and_then(|arr| arr.first())
            .map(|st| (st["additions"].as_u64(), st["deletions"].as_u64()))
            .unwrap_or((None, None));
        owned.push(OwnedTool {
            id: id.to_owned(),
            call,
            output: part["output"].as_str().map(ToOwned::to_owned),
            diff,
            additions,
            deletions,
            is_error: part["isError"].as_bool().unwrap_or(false),
            exit_code: part["exitCode"].as_i64().map(|n| n as i32),
        });
    }
    if owned.is_empty() {
        return None;
    }
    let evidence: Vec<zeronium_proto::ToolEvidence<'_>> = owned
        .iter()
        .map(|t| zeronium_proto::ToolEvidence {
            id: &t.id,
            call: &t.call,
            output: t.output.as_deref(),
            diff: t.diff.as_ref(),
            additions: t.additions,
            deletions: t.deletions,
            is_error: t.is_error,
            exit_code: t.exit_code,
            duration_ms: None,
        })
        .collect();
    let mut out = Vec::new();
    for part in parts {
        if part["kind"].as_str() == Some("text")
            && let (Some(id), Some(text)) = (part["id"].as_str(), part["text"].as_str())
        {
            out.extend(zeronium_proto::ground_text_part(id, text, &evidence));
        }
    }
    (!out.is_empty()).then_some(out)
}
