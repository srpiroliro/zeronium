use serde_json::Value as Json;
use zgx_script::Value;

pub fn text(value: &Value) -> String {
    match value {
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    }
}

pub fn json_to_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_f64().map_or(Value::Nil, Value::Num),
        Json::String(s) => Value::from(s.as_str()),
        Json::Array(items) => Value::List(items.iter().map(json_to_value).collect::<Vec<_>>().into()),
        Json::Object(map) => Value::record(map.iter().map(|(k, v)| (k.as_str(), json_to_value(v)))),
    }
}

pub fn value_to_json(value: &Value) -> Json {
    match value {
        Value::Nil => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Num(n) => {
            if n.is_finite() && n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n < (i64::MAX as f64) {
                if *n >= 0.0 {
                    Json::Number(serde_json::Number::from(*n as u64))
                } else {
                    Json::Number(serde_json::Number::from(*n as i64))
                }
            } else {
                serde_json::Number::from_f64(*n).map_or(Json::Null, Json::Number)
            }
        }
        Value::Str(s) => Json::String(s.to_string()),
        Value::List(items) => Json::Array(items.iter().map(value_to_json).collect()),
        Value::Map(fields) => {
            let mut map = serde_json::Map::with_capacity(fields.len());
            for (k, v) in fields.iter() {
                map.insert(k.to_string(), value_to_json(v));
            }
            Json::Object(map)
        }
        other => serde_json::from_str(&other.to_json()).unwrap_or(Json::Null),
    }
}

pub fn open_browser(url: &str) -> std::io::Result<()> {
    if no_browser(url) {
        return Ok(());
    }
    if cfg!(target_os = "macos") && std::env::var_os("ZERONIUM_ZGX_PRIVATE_SIGNIN").is_some() {
        return std::process::Command::new("/usr/bin/open")
            .args(["-na", "Google Chrome", "--args", "--incognito", url])
            .spawn()
            .map(|_| ());
    }
    open::that_detached(url)
}

pub fn no_browser(url: &str) -> bool {
    let Some(setting) = crate::dev::smoke_switch("ZERONIUM_ZGX_NO_BROWSER") else {
        return false;
    };
    let host = url.split("://").nth(1).and_then(|rest| rest.split(['/', '?']).next()).unwrap_or("");
    eprintln!("zeronium-zgx: (not opened: a page on {host})");
    if setting != "1" {
        #[cfg(unix)]
        {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let written = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&setting)
                .and_then(|mut file| file.write_all(url.as_bytes()));
            if let Err(error) = written {
                eprintln!("zeronium-zgx: the page couldn't be written for the rig: {error}");
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn direct_json_value_conversions_match_round_trips() {
        let samples = [
            json!(null),
            json!(true),
            json!(false),
            json!(0),
            json!(42),
            json!(-7),
            json!(3.25),
            json!("hello 日本語"),
            json!([]),
            json!([1, "two", null, true, { "nested": [3, 4] }]),
            json!({}),
            json!({ "a": 1, "b": "x", "c": null, "d": { "e": false, "f": [1.5, -2] } }),
        ];
        for sample in samples {
            let direct = json_to_value(&sample);
            let parsed = Value::from_json(&sample.to_string()).expect("valid json");
            assert_eq!(direct, parsed, "json_to_value mismatch for {sample}");
            let back = value_to_json(&direct);
            assert_eq!(back, sample, "value_to_json mismatch for {sample}");
        }
        // Whole floats convert to integer JSON numbers so u32/i64 serde targets succeed.
        let cfg = Value::record([("maxTurns", Value::Num(10.0)), ("temp", Value::Num(0.5))]);
        let out = value_to_json(&cfg);
        assert_eq!(out["maxTurns"].as_u64(), Some(10));
        assert_eq!(out["temp"].as_f64(), Some(0.5));
    }
}
