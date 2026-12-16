use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use zeronium_proto::{HarnessId, UserInputAnswer, UserInputQuestion};

enum Kind {
    Text {
        allows_empty: bool,
    },
    Number {
        integer: bool,
    },
    Boolean,
    Choice {
        values: Vec<String>,
        labels: Vec<String>,
    },
    MultiChoice {
        values: Vec<String>,
        labels: Vec<String>,
        min_items: usize,
        max_items: usize,
    },
}

struct Field {
    key: String,
    required: bool,
    kind: Kind,
    default: Option<Value>,
    companion_key: Option<String>,
    question_id: String,
}

pub(super) struct Form {
    fields: Vec<Field>,
    pub(super) questions: Vec<UserInputQuestion>,
    confirm_id: Option<String>,
    allow_other: bool,
}

pub(super) fn decline() -> Value {
    json!({ "action": "decline" })
}

pub(super) fn cancel() -> Value {
    json!({ "action": "cancel" })
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_antigravity_question_id(id: &str) -> bool {
    id.strip_prefix('q')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_antigravity_other_property(prop: &Value) -> bool {
    prop.get("type").and_then(Value::as_str) == Some("string")
        && prop.get("title").and_then(Value::as_str) == Some("Other")
        && prop.get("enum").is_none_or(Value::is_null)
        && prop.get("oneOf").is_none_or(Value::is_null)
}

struct ParsedOptions {
    values: Vec<String>,
    labels: Vec<String>,
    descriptions: Vec<String>,
}

fn disambiguate_labels(values: &[String], mut labels: Vec<String>, descriptions: &mut [String]) -> Vec<String> {
    let unique = |list: &[String]| list.iter().collect::<HashSet<_>>().len() == list.len();
    if unique(&labels) {
        return labels;
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for label in &labels {
        *counts.entry(label.as_str()).or_insert(0) += 1;
    }
    let mut relabeled: Vec<String> = labels
        .iter()
        .zip(values.iter())
        .map(|(label, value)| {
            if counts.get(label.as_str()).copied().unwrap_or(0) > 1 {
                serde_json::to_string(value).unwrap_or_else(|_| value.clone())
            } else {
                label.clone()
            }
        })
        .collect();
    if !unique(&relabeled) {
        relabeled = values
            .iter()
            .map(|value| serde_json::to_string(value).unwrap_or_else(|_| value.clone()))
            .collect();
    }
    for ((old, new), desc) in labels.iter().zip(relabeled.iter()).zip(descriptions.iter_mut()) {
        if desc == old || desc == new {
            desc.clear();
        }
    }
    labels = relabeled;
    labels
}

fn parse_enum_options(field: &Value) -> Option<ParsedOptions> {
    let raw_values = field.get("enum").and_then(Value::as_array)?;
    if raw_values.is_empty() {
        return None;
    }
    let values: Vec<String> = raw_values
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect::<Option<_>>()?;
    let raw_labels: Vec<String> = field
        .get("enumNames")
        .and_then(Value::as_array)
        .and_then(|names| {
            names
                .iter()
                .map(|n| n.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .filter(|names| names.len() == values.len())
        .unwrap_or_else(|| {
            values
                .iter()
                .map(|v| {
                    let trimmed = v.trim();
                    if trimmed.is_empty() {
                        serde_json::to_string(v).unwrap_or_else(|_| v.clone())
                    } else {
                        trimmed.to_owned()
                    }
                })
                .collect()
        });
    let mut descriptions = vec![String::new(); values.len()];
    let labels = disambiguate_labels(&values, raw_labels, &mut descriptions);
    Some(ParsedOptions {
        values,
        labels,
        descriptions,
    })
}

fn parse_titled_options(entries: &[Value]) -> Option<ParsedOptions> {
    if entries.is_empty() {
        return None;
    }
    let mut values = Vec::with_capacity(entries.len());
    let mut labels = Vec::with_capacity(entries.len());
    let mut descriptions = Vec::with_capacity(entries.len());
    for option in entries {
        let value = option.get("const")?.as_str()?.to_owned();
        let label = non_empty_str(option.get("title"))
            .or_else(|| {
                let trimmed = value.trim();
                (!trimmed.is_empty()).then_some(trimmed)
            })
            .map(str::to_owned)
            .unwrap_or_else(|| serde_json::to_string(&value).unwrap_or_else(|_| value.clone()));
        let desc = non_empty_str(option.get("description"))
            .filter(|d| *d != label)
            .unwrap_or("")
            .to_owned();
        values.push(value);
        labels.push(label);
        descriptions.push(desc);
    }
    let labels = disambiguate_labels(&values, labels, &mut descriptions);
    Some(ParsedOptions {
        values,
        labels,
        descriptions,
    })
}

fn parse_options(field: &Value) -> Option<ParsedOptions> {
    if let Some(entries) = field
        .get("oneOf")
        .or_else(|| field.get("anyOf"))
        .and_then(Value::as_array)
    {
        return parse_titled_options(entries);
    }
    if field.get("enum").is_some_and(|v| !v.is_null()) {
        return parse_enum_options(field);
    }
    None
}

fn parse_kind(field: &Value) -> Option<(Kind, Vec<String>)> {
    match field.get("type").and_then(Value::as_str)? {
        "boolean" => Some((Kind::Boolean, Vec::new())),
        "number" => Some((Kind::Number { integer: false }, Vec::new())),
        "integer" => Some((Kind::Number { integer: true }, Vec::new())),
        "string" => {
            let has_enum = field.get("enum").is_some_and(|v| !v.is_null());
            let has_one_of = field.get("oneOf").is_some_and(|v| !v.is_null());
            if !has_enum && !has_one_of {
                let min_length = field.get("minLength").and_then(Value::as_u64).unwrap_or(0);
                return Some((
                    Kind::Text {
                        allows_empty: min_length == 0,
                    },
                    Vec::new(),
                ));
            }
            let parsed = parse_options(field)?;
            Some((
                Kind::Choice {
                    values: parsed.values,
                    labels: parsed.labels,
                },
                parsed.descriptions,
            ))
        }
        "array" => {
            let items = field.get("items")?;
            let parsed = if items.get("type").and_then(Value::as_str) == Some("string") {
                parse_enum_options(items)?
            } else if items.get("type").is_none_or(Value::is_null) {
                let entries = items
                    .get("anyOf")
                    .or_else(|| items.get("oneOf"))
                    .and_then(Value::as_array)?;
                parse_titled_options(entries)?
            } else {
                return None;
            };
            let min_items = field
                .get("minItems")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(0);
            let max_items = field
                .get("maxItems")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(usize::MAX);
            if max_items == 0 || min_items > max_items || min_items > parsed.values.len() {
                return None;
            }
            Some((
                Kind::MultiChoice {
                    values: parsed.values,
                    labels: parsed.labels,
                    min_items,
                    max_items,
                },
                parsed.descriptions,
            ))
        }
        _ => None,
    }
}

pub(super) fn form_for_harness(harness: HarnessId, params: &Value) -> Option<Form> {
    match params.get("mode").and_then(Value::as_str) {
        Some("form") | None => {}
        Some(_) => return None,
    }
    let schema = params.get("requestedSchema")?;
    let properties = match schema.get("properties") {
        Some(Value::Object(properties)) => properties.clone(),
        None | Some(Value::Null) => Map::new(),
        Some(_) => return None,
    };
    let required: HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let allow_other = params
        .get("_meta")
        .and_then(|meta| meta.get("cognition.ai/allowOther"))
        .and_then(Value::as_bool)
        == Some(true);
    let is_antigravity = harness == HarnessId::Antigravity;

    if properties.is_empty() {
        let question = UserInputQuestion {
            secret: None,
            note: None,
            id: super::new_message_id(),
            header: "Confirmation".into(),
            question: if message.is_empty() {
                "The agent asks to continue. Accept?".into()
            } else {
                message.to_owned()
            },
            options: vec!["Accept".into(), "Decline".into()],
            option_descriptions: Vec::new(),
            prefill: None,
            multiline: false,
            multi_select: false,
        };
        return Some(Form {
            fields: Vec::new(),
            confirm_id: Some(question.id.clone()),
            questions: vec![question],
            allow_other: false,
        });
    }

    struct RawField {
        key: String,
        property: Value,
        kind: Kind,
        descriptions: Vec<String>,
    }

    let mut raw_fields = Vec::with_capacity(properties.len());
    let mut is_optional_text: HashSet<String> = HashSet::new();
    for (key, prop) in &properties {
        if key.trim() != key || key.is_empty() {
            return None;
        }
        let (kind, descriptions) = parse_kind(prop)?;
        if matches!(kind, Kind::Text { .. }) && !required.contains(key.as_str()) {
            is_optional_text.insert(key.clone());
        }
        raw_fields.push(RawField {
            key: key.clone(),
            property: prop.clone(),
            kind,
            descriptions,
        });
    }

    // Fold companion `<id>__other` / `<id>_other` optional text fields into their choice field
    // so the user answers in one step (option pick or custom typed text).
    // For Antigravity, also fold `qN_other` ("Other") into multi-select `qN` questions.
    let mut companions: HashMap<String, String> = HashMap::new();
    let mut folded: HashSet<String> = HashSet::new();
    for raw in &raw_fields {
        match &raw.kind {
            Kind::Choice { .. } if !required.contains(raw.key.as_str()) => {
                for candidate in [format!("{}__other", raw.key), format!("{}_other", raw.key)] {
                    if is_optional_text.contains(&candidate) {
                        companions.insert(raw.key.clone(), candidate.clone());
                        folded.insert(candidate);
                        break;
                    }
                }
            }
            Kind::MultiChoice { .. } if is_antigravity => {
                let candidate = format!("{}_other", raw.key);
                if is_optional_text.contains(&candidate)
                    && properties
                        .get(&candidate)
                        .is_some_and(is_antigravity_other_property)
                {
                    companions.insert(raw.key.clone(), candidate.clone());
                    folded.insert(candidate);
                }
            }
            _ => {}
        }
    }

    let mut visible: Vec<RawField> = raw_fields
        .into_iter()
        .filter(|f| !folded.contains(&f.key))
        .collect();

    // Antigravity sends `q1`, `q10`, `q2` in lexical key order; restore numeric question order.
    if is_antigravity
        && visible.len() > 1
        && visible.iter().all(|f| is_antigravity_question_id(&f.key))
    {
        visible.sort_by_key(|f| f.key[1..].parse::<u64>().unwrap_or(u64::MAX));
    }

    let total_visible = visible.len();
    let mut fields = Vec::with_capacity(total_visible);
    let mut questions = Vec::with_capacity(total_visible);

    for (index, mut raw) in visible.into_iter().enumerate() {
        let title = non_empty_str(raw.property.get("title"));
        let description = non_empty_str(raw.property.get("description"));
        let default = raw
            .property
            .get("default")
            .filter(|d| !d.is_null())
            .cloned();

        let (header, question_text) = if is_antigravity && description.is_none() && title.is_some() {
            let header = if total_visible > 1 {
                format!("Question {}", index + 1)
            } else {
                "Question".into()
            };
            (header, title.unwrap().to_owned())
        } else {
            let header = title
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if total_visible > 1 {
                        format!("Question {}", index + 1)
                    } else {
                        "Question".into()
                    }
                });
            let mut text = description
                .or(title)
                .unwrap_or(raw.key.as_str())
                .to_owned();
            if index == 0 && !message.is_empty() && message != text {
                text = format!("{message}\n\n{text}");
            }
            (header, text)
        };

        let (options, multi_select) = match &raw.kind {
            Kind::Boolean => (vec!["Yes".into(), "No".into()], false),
            Kind::Choice { labels, .. } => (labels.clone(), false),
            Kind::MultiChoice { labels, .. } => (labels.clone(), true),
            Kind::Text { .. } | Kind::Number { .. } => (Vec::new(), false),
        };
        if raw.descriptions.iter().all(String::is_empty) {
            raw.descriptions.clear();
        }
        let prefill = match (&raw.kind, &default) {
            (Kind::Text { .. } | Kind::Number { .. }, Some(Value::String(s))) => Some(s.clone()),
            (Kind::Number { .. }, Some(Value::Number(n))) => Some(n.to_string()),
            _ => None,
        };
        let question = UserInputQuestion {
            secret: None,
            note: None,
            id: super::new_message_id(),
            header,
            question: question_text,
            options,
            option_descriptions: raw.descriptions,
            prefill,
            multiline: false,
            multi_select,
        };
        let companion_key = companions.remove(&raw.key);
        fields.push(Field {
            required: required.contains(raw.key.as_str()),
            key: raw.key,
            kind: raw.kind,
            default,
            companion_key,
            question_id: question.id.clone(),
        });
        questions.push(question);
    }

    Some(Form {
        fields,
        questions,
        confirm_id: None,
        allow_other,
    })
}

impl Form {
    pub(super) fn response(&self, answers: &[UserInputAnswer]) -> Value {
        let labels_for = |id: &str| -> Option<&[String]> {
            answers
                .iter()
                .find(|a| a.question_id == id)
                .map(|a| a.labels.as_slice())
        };
        if answers.is_empty() {
            return cancel();
        }
        if let Some(id) = &self.confirm_id {
            let accepted =
                labels_for(id).is_some_and(|l| l.iter().any(|l| l.eq_ignore_ascii_case("accept")));
            return if accepted {
                json!({ "action": "accept", "content": {} })
            } else {
                decline()
            };
        }
        let mut content = Map::new();
        for field in &self.fields {
            let given: Vec<&str> = labels_for(&field.question_id)
                .unwrap_or_default()
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            match &field.kind {
                Kind::Text { allows_empty } => {
                    if !given.is_empty() {
                        content.insert(field.key.clone(), Value::String(given.join("\n")));
                    } else if let Some(default) = &field.default {
                        content.insert(field.key.clone(), default.clone());
                    } else if field.required {
                        if *allows_empty {
                            content.insert(field.key.clone(), Value::String(String::new()));
                        } else {
                            return cancel();
                        }
                    }
                }
                Kind::Number { integer } => {
                    if let Some(text) = given.first() {
                        let parsed = if *integer {
                            text.parse::<i64>().ok().map(Value::from)
                        } else {
                            text.parse::<f64>()
                                .ok()
                                .and_then(serde_json::Number::from_f64)
                                .map(Value::Number)
                        };
                        match parsed {
                            Some(val) => {
                                content.insert(field.key.clone(), val);
                            }
                            None => return cancel(),
                        }
                    } else if let Some(default) = &field.default {
                        content.insert(field.key.clone(), default.clone());
                    } else if field.required {
                        return cancel();
                    }
                }
                Kind::Boolean => {
                    if let Some(text) = given.first() {
                        let val = if text.eq_ignore_ascii_case("yes")
                            || text.eq_ignore_ascii_case("true")
                        {
                            Some(true)
                        } else if text.eq_ignore_ascii_case("no")
                            || text.eq_ignore_ascii_case("false")
                        {
                            Some(false)
                        } else {
                            None
                        };
                        match val {
                            Some(b) => {
                                content.insert(field.key.clone(), Value::Bool(b));
                            }
                            None => return cancel(),
                        }
                    } else if let Some(default) = &field.default {
                        content.insert(field.key.clone(), default.clone());
                    } else if field.required {
                        return cancel();
                    }
                }
                Kind::Choice { values, labels } => {
                    if !given.is_empty() {
                        let joined = given.join("\n");
                        let matched = labels
                            .iter()
                            .position(|l| l == joined.as_str())
                            .or_else(|| values.iter().position(|v| v == joined.as_str()));
                        if let Some(at) = matched {
                            content.insert(field.key.clone(), Value::String(values[at].clone()));
                        } else if let Some(companion) = &field.companion_key {
                            content.insert(companion.clone(), Value::String(joined));
                        } else if self.allow_other {
                            content.insert(field.key.clone(), Value::String(joined));
                        } else {
                            return cancel();
                        }
                    } else if let Some(default) = &field.default {
                        content.insert(field.key.clone(), default.clone());
                    } else if field.required {
                        return cancel();
                    }
                }
                Kind::MultiChoice {
                    values,
                    labels,
                    min_items,
                    max_items,
                } => {
                    let mut chosen: Vec<String> = Vec::new();
                    let mut extras: Vec<&str> = Vec::new();
                    for text in &given {
                        let matched = labels
                            .iter()
                            .position(|l| l == text)
                            .or_else(|| values.iter().position(|v| v == text));
                        if let Some(at) = matched {
                            let val = &values[at];
                            if !chosen.contains(val) {
                                chosen.push(val.clone());
                            }
                        } else {
                            extras.push(*text);
                        }
                    }
                    if !extras.is_empty() {
                        let Some(companion) = &field.companion_key else {
                            return cancel();
                        };
                        if !chosen.is_empty() {
                            if chosen.len() > *max_items {
                                return cancel();
                            }
                            content.insert(
                                field.key.clone(),
                                Value::Array(chosen.into_iter().map(Value::String).collect()),
                            );
                        }
                        content.insert(companion.clone(), Value::String(extras.join("\n")));
                    } else if chosen.is_empty() {
                        if let Some(default) = &field.default {
                            content.insert(field.key.clone(), default.clone());
                        } else if field.required {
                            if *min_items == 0 {
                                content.insert(field.key.clone(), Value::Array(Vec::new()));
                            } else {
                                return cancel();
                            }
                        }
                    } else if chosen.len() >= *min_items && chosen.len() <= *max_items {
                        content.insert(
                            field.key.clone(),
                            Value::Array(chosen.into_iter().map(Value::String).collect()),
                        );
                    } else {
                        return cancel();
                    }
                }
            }
        }
        json!({ "action": "accept", "content": content })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ans(q: &UserInputQuestion, labels: &[&str]) -> UserInputAnswer {
        UserInputAnswer {
            question_id: q.id.clone(),
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn antigravity_ask_question_orders_numerically_and_routes_other_text() {
        let params = json!({
            "sessionId": "s-1",
            "mode": "form",
            "message": "The agent has 3 questions.",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "How should I push commit 920857e6?",
                        "oneOf": [
                            { "const": "1", "title": "(Recommended) Fast-forward main and push" },
                            { "const": "2", "title": "Push worktree branch only" }
                        ]
                    },
                    "q1_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" },
                    "q10": {
                        "type": "string",
                        "title": "Ship release notes?",
                        "oneOf": [
                            { "const": "1", "title": "Yes" },
                            { "const": "2", "title": "No" }
                        ]
                    },
                    "q10_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" },
                    "q2": {
                        "type": "array",
                        "title": "Which checks should run?",
                        "items": {
                            "anyOf": [
                                { "const": "1", "title": "Type checking" },
                                { "const": "2", "title": "Unit tests" },
                                { "const": "3", "title": "Fuzzing" }
                            ]
                        }
                    },
                    "q2_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" }
                }
            }
        });

        let form = form_for_harness(HarnessId::Antigravity, &params).expect("antigravity form");
        assert_eq!(form.questions.len(), 3);
        assert_eq!(form.questions[0].header, "Question 1");
        assert_eq!(form.questions[0].question, "How should I push commit 920857e6?");
        assert_eq!(
            form.questions[0].options,
            vec!["(Recommended) Fast-forward main and push", "Push worktree branch only"]
        );
        assert!(!form.questions[0].multi_select);

        assert_eq!(form.questions[1].header, "Question 2");
        assert_eq!(form.questions[1].question, "Which checks should run?");
        assert!(form.questions[1].multi_select);

        assert_eq!(form.questions[2].header, "Question 3");
        assert_eq!(form.questions[2].question, "Ship release notes?");

        // Selecting options directly maps back to `const` wire values.
        assert_eq!(
            form.response(&[
                ans(&form.questions[0], &["Push worktree branch only"]),
                ans(&form.questions[1], &["Type checking", "Fuzzing"]),
                ans(&form.questions[2], &["Yes"]),
            ]),
            json!({
                "action": "accept",
                "content": { "q1": "2", "q2": ["1", "3"], "q10": "1" }
            })
        );

        // Typing custom answers routes to `qN_other`; skipping optional q10 still accepts.
        assert_eq!(
            form.response(&[
                ans(&form.questions[0], &["Cherry-pick only the last commit"]),
                ans(&form.questions[1], &["Only integration tests"]),
            ]),
            json!({
                "action": "accept",
                "content": {
                    "q1_other": "Cherry-pick only the last commit",
                    "q2_other": "Only integration tests"
                }
            })
        );

        // Multi-select can combine picked options AND custom text into `q2` + `q2_other`.
        assert_eq!(
            form.response(&[ans(
                &form.questions[1],
                &["Type checking", "Fuzzing", "Also run clippy"]
            )]),
            json!({
                "action": "accept",
                "content": {
                    "q2": ["1", "3"],
                    "q2_other": "Also run clippy"
                }
            })
        );

        // Dismissing returns cancel.
        assert_eq!(form.response(&[]), cancel());
    }

    #[test]
    fn generic_acp_form_handles_types_allow_other_and_descriptions() {
        let params = json!({
            "mode": "form",
            "message": "Deploy config",
            "_meta": { "cognition.ai/allowOther": true },
            "requestedSchema": {
                "type": "object",
                "required": ["env", "replicas"],
                "properties": {
                    "env": {
                        "type": "string",
                        "title": "Environment",
                        "oneOf": [
                            { "const": "staging", "title": "Staging", "description": "Safe pre-prod cluster" },
                            { "const": "prod", "title": "Production", "description": "Live user traffic" }
                        ]
                    },
                    "replicas": { "type": "integer", "title": "Replicas", "default": 2 },
                    "dry_run": { "type": "boolean", "title": "Dry run" }
                }
            }
        });

        let form = form_for_harness(HarnessId::Devin, &params).expect("devin form");
        let env_q = form.questions.iter().find(|q| q.header == "Environment").unwrap();
        assert_eq!(env_q.options, vec!["Staging", "Production"]);
        assert_eq!(
            env_q.option_descriptions,
            vec!["Safe pre-prod cluster", "Live user traffic"]
        );
        let rep_q = form.questions.iter().find(|q| q.header == "Replicas").unwrap();
        assert_eq!(rep_q.prefill.as_deref(), Some("2"));
        let dry_q = form.questions.iter().find(|q| q.header == "Dry run").unwrap();

        assert_eq!(
            form.response(&[
                ans(env_q, &["canary-eu"]),
                ans(rep_q, &["4"]),
                ans(dry_q, &["No"]),
            ]),
            json!({
                "action": "accept",
                "content": { "env": "canary-eu", "replicas": 4, "dry_run": false }
            })
        );
    }

    #[test]
    fn empty_properties_produce_confirmation_and_url_mode_declines() {
        let confirm = form_for_harness(
            HarnessId::Antigravity,
            &json!({
                "mode": "form",
                "message": "Proceed?",
                "requestedSchema": { "type": "object", "properties": {} }
            }),
        )
        .unwrap();
        assert_eq!(confirm.questions[0].options, vec!["Accept", "Decline"]);
        assert_eq!(
            confirm.response(&[ans(&confirm.questions[0], &["Accept"])]),
            json!({ "action": "accept", "content": {} })
        );
        assert_eq!(
            confirm.response(&[ans(&confirm.questions[0], &["Decline"])]),
            decline()
        );
        assert_eq!(confirm.response(&[]), cancel());

        assert!(
            form_for_harness(
                HarnessId::Antigravity,
                &json!({ "mode": "url", "url": "https://example.com", "elicitationId": "e1" })
            )
            .is_none()
        );
    }
}
