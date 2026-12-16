//! Values the person typed into a `request_secret` card. They reach this device by a direct
//! RPC (`AnswerSecretRequest`), never through the chat, and land in owner-only files whose
//! paths are all the agent gets back. A command then reads one inside itself, as
//! `"$(cat <file>)"`, so the value stays out of the transcript and the model's context
//! unless the agent prints it.
//!
//! Temporary files (the default) go 24 hours after they were saved; forever files stay
//! until the person deletes them. Every saved value is also masked in output kept in chats
//! (`zeronium_proto::redact::remember_secret`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use zeronium_proto::{SecretLifetime, SecretRequest};

/// The most a single value may hold.
pub const MAX_SECRET_BYTES: usize = 64 * 1024;
pub const MAX_FIELDS: usize = 8;

const TEMPORARY_DIR: &str = "temporary";
const FOREVER_DIR: &str = "kept";

#[derive(Debug)]
pub struct SecretFiles {
    root: PathBuf,
    /// Files saved for a card whose `request_secret` call hasn't taken them yet.
    saved: Mutex<HashMap<String, BTreeMap<String, PathBuf>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SecretFiles {
    /// Opens `<data dir>/secrets`, drops expired temporary files and masks the values
    /// of the ones left.
    pub fn open(data_dir: &Path) -> Arc<Self> {
        let files = Arc::new(Self {
            root: data_dir.join("secrets"),
            saved: Mutex::new(HashMap::new()),
        });
        files.sweep();
        for dir in [TEMPORARY_DIR, FOREVER_DIR] {
            for path in list(&files.root.join(dir)) {
                if let Ok(value) = std::fs::read_to_string(&path) {
                    zeronium_proto::redact::remember_secret(&value);
                }
            }
        }
        files
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Writes one file per answered field and keeps their paths for `take`.
    pub fn save(
        &self,
        request_id: &str,
        request: &SecretRequest,
        values: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, PathBuf>, String> {
        let values = checked_values(request, values)?;
        // Held while writing, so two answers to one card can't both save.
        let mut saved = lock(&self.saved);
        if saved.contains_key(request_id) {
            return Err("This secret request was already answered.".into());
        }
        let dir = self.root.join(match request.lifetime {
            SecretLifetime::Temporary => TEMPORARY_DIR,
            SecretLifetime::Forever => FOREVER_DIR,
        });
        private_dir(&self.root).map_err(|e| format!("Couldn't make the secrets folder: {e}"))?;
        private_dir(&dir).map_err(|e| format!("Couldn't make the secrets folder: {e}"))?;
        let mut written = BTreeMap::new();
        for (name, value) in values {
            let path = dir.join(file_name(request, &name));
            if let Err(e) = crate::write_private_atomic(&path, value.as_bytes()) {
                for path in written.values() {
                    let _ = std::fs::remove_file(path);
                }
                return Err(format!("Couldn't save the secret: {e}"));
            }
            zeronium_proto::redact::remember_secret(&value);
            written.insert(name, path);
        }
        saved.insert(request_id.to_owned(), written.clone());
        Ok(written)
    }

    /// The files saved for a card, handed over once.
    pub fn take(&self, request_id: &str) -> Option<BTreeMap<String, PathBuf>> {
        lock(&self.saved).remove(request_id)
    }

    /// Deletes a card's files when nobody can receive them any more.
    pub fn discard(&self, request_id: &str) {
        if let Some(files) = self.take(request_id) {
            for path in files.values() {
                remove(path);
            }
        }
    }

    /// Deletes temporary files saved more than 24 hours ago.
    pub fn sweep(&self) {
        let max_age = Duration::from_millis(SecretLifetime::TEMPORARY_MS as u64);
        let now = SystemTime::now();
        for path in list(&self.root.join(TEMPORARY_DIR)) {
            let expired = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|at| now.duration_since(at).ok())
                .is_none_or(|age| age > max_age);
            if expired {
                remove(&path);
            }
        }
    }
}

fn remove(path: &Path) {
    if let Ok(value) = std::fs::read_to_string(path) {
        zeronium_proto::redact::forget_secret(&value);
    }
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "secrets: couldn't delete a secret file");
    }
}

fn list(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect()
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A temporary file's name says nothing; a kept one names what it holds, so the person
/// can find and delete it.
fn file_name(request: &SecretRequest, field: &str) -> String {
    let random = uuid::Uuid::new_v4().simple().to_string();
    match request.lifetime {
        SecretLifetime::Temporary => random,
        SecretLifetime::Forever => {
            let label = slug(&request.label);
            let label = if label.is_empty() { "secret".to_owned() } else { label };
            if request.fields.len() > 1 {
                format!("{label}-{}-{}", slug(field), &random[..8])
            } else {
                format!("{label}-{}", &random[..8])
            }
        }
    }
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// Each answered field's value, trimmed. Every required field must be answered, and
/// nothing else may be.
fn checked_values(
    request: &SecretRequest,
    values: &BTreeMap<String, String>,
) -> Result<Vec<(String, String)>, String> {
    if let Some(unknown) = values.keys().find(|k| !request.fields.iter().any(|f| &f.name == *k)) {
        return Err(format!("This request doesn't ask for `{unknown}`."));
    }
    let mut out = Vec::new();
    for field in &request.fields {
        let value = values.get(&field.name).map(|v| v.trim()).unwrap_or_default();
        if value.is_empty() {
            if field.optional {
                continue;
            }
            return Err(format!("{} is empty.", field.label));
        }
        if value.len() > MAX_SECRET_BYTES {
            return Err(format!("{} is too long.", field.label));
        }
        out.push((field.name.clone(), value.to_owned()));
    }
    if out.is_empty() {
        return Err("Nothing to save.".into());
    }
    Ok(out)
}

/// The card's one question. Apps that know `secret` show its fields; older ones show this
/// text and a lone "Decline", and an answer typed there is never used.
pub fn question(request: &SecretRequest) -> zeronium_proto::UserInputQuestion {
    zeronium_proto::UserInputQuestion {
        id: crate::sessions::SECRET_QUESTION_ID.to_owned(),
        header: format!("Secret: {}", request.label),
        question: format!(
            "{}\n\nThis needs a newer Zeronium to answer privately. Don't type the secret here: \
             pick Decline, then update Zeronium on this device.",
            request.reason
        ),
        options: vec![zeronium_proto::SECRET_DECLINED_LABEL.to_owned()],
        secret: Some(request.clone()),
        ..Default::default()
    }
}

/// How a `request_secret` call ended.
pub enum Outcome {
    Saved(BTreeMap<String, PathBuf>),
    Declined,
    Cancelled,
}

/// What the agent reads. It never holds a value.
pub fn reply(request: &SecretRequest, outcome: Outcome) -> serde_json::Value {
    match outcome {
        Outcome::Saved(files) => {
            let kept = match request.lifetime {
                SecretLifetime::Temporary => "It's deleted 24 hours after it was saved.",
                SecretLifetime::Forever => "It stays until the person deletes it.",
            };
            let paths: BTreeMap<&String, String> = files
                .iter()
                .map(|(name, path)| (name, path.display().to_string()))
                .collect();
            let mut out = serde_json::json!({
                "status": "saved",
                "lifetime": request.lifetime,
                "files": paths,
                "note": format!(
                    "Each file holds one value, readable only by this user. Read it inside the command that \
                     needs it, e.g. TOKEN=\"$(cat <file>)\" some-cli or some-cli --password-file <file>. \
                     Never print, echo or cat it on its own, and never write the value into the chat, \
                     a commit or another file. {kept}"
                ),
            });
            if let [(_, path)] = paths.iter().collect::<Vec<_>>().as_slice() {
                out["file"] = serde_json::json!(path);
            }
            out
        }
        Outcome::Declined => serde_json::json!({
            "status": "declined",
            "note": "The person declined. Don't ask for it in chat or another way; say what's blocked and go on without it.",
        }),
        Outcome::Cancelled => serde_json::json!({
            "status": "cancelled",
            "note": "The card closed before it was answered. Ask again only if the secret is still needed.",
        }),
    }
}

/// Deletes a card's saved files if its `request_secret` call ends without taking them.
pub struct Unclaimed {
    pub files: Arc<SecretFiles>,
    pub request_id: String,
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        self.files.discard(&self.request_id);
    }
}

/// Checks and tidies what an agent asked for. Returns the card it may show.
pub fn checked_request(mut request: SecretRequest) -> Result<SecretRequest, String> {
    fn clip(text: &str, max: usize) -> String {
        text.trim().chars().take(max).collect()
    }
    request.label = clip(&request.label, 120);
    request.reason = clip(&request.reason, 2000);
    if request.label.is_empty() {
        return Err("`label` is required, e.g. \"GitHub token\".".into());
    }
    if request.reason.is_empty() {
        return Err("`reason` is required: what it's for and where to get it.".into());
    }
    request.url = match request.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        None => None,
        Some(url) if (url.starts_with("https://") || url.starts_with("http://")) && url.len() <= 2048 => {
            Some(url.to_owned())
        }
        Some(_) => return Err("`url` must be an http(s) link.".into()),
    };
    if request.fields.is_empty() {
        request.fields.push(zeronium_proto::SecretField {
            name: "value".into(),
            label: request.label.clone(),
            ..Default::default()
        });
    }
    if request.fields.len() > MAX_FIELDS {
        return Err(format!("At most {MAX_FIELDS} fields."));
    }
    let mut seen = std::collections::HashSet::new();
    for field in &mut request.fields {
        field.name = field.name.trim().to_owned();
        let valid = field.name.len() <= 32
            && field.name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && field.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(format!(
                "Field name `{}` must start with a letter and use only letters, digits and _ (at most 32).",
                field.name
            ));
        }
        if !seen.insert(field.name.clone()) {
            return Err(format!("Field name `{}` is used twice.", field.name));
        }
        field.label = clip(&field.label, 120);
        if field.label.is_empty() {
            field.label = field.name.clone();
        }
        field.placeholder = field
            .placeholder
            .as_deref()
            .map(|p| clip(p, 200))
            .filter(|p| !p.is_empty());
    }
    if request.fields.iter().all(|f| f.optional) {
        return Err("At least one field must be required.".into());
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeronium_proto::SecretField;

    fn request(lifetime: SecretLifetime, fields: &[(&str, bool)]) -> SecretRequest {
        checked_request(SecretRequest {
            label: "Deploy login".into(),
            reason: "To push the release".into(),
            url: None,
            fields: fields
                .iter()
                .map(|(name, optional)| SecretField {
                    name: (*name).into(),
                    label: (*name).into(),
                    optional: *optional,
                    ..Default::default()
                })
                .collect(),
            lifetime,
        })
        .unwrap()
    }

    #[test]
    fn saves_owner_only_files_and_hands_them_over_once() {
        let dir = tempfile::tempdir().unwrap();
        let files = SecretFiles::open(dir.path());
        let req = request(SecretLifetime::Temporary, &[("user", false), ("password", false), ("otp", true)]);
        let values = BTreeMap::from([
            ("user".to_owned(), "ana@example.com".to_owned()),
            ("password".to_owned(), "  hunter2-hunter2\n".to_owned()),
        ]);
        let saved = files.save("r1", &req, &values).unwrap();
        assert_eq!(saved.len(), 2, "the empty optional field has no file");
        let password = &saved["password"];
        assert_eq!(std::fs::read_to_string(password).unwrap(), "hunter2-hunter2");
        assert!(password.starts_with(dir.path().join("secrets").join(TEMPORARY_DIR)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(password).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let dir_mode = std::fs::metadata(password.parent().unwrap()).unwrap().permissions().mode();
            assert_eq!(dir_mode & 0o777, 0o700);
        }
        assert_eq!(files.take("r1"), Some(saved));
        assert_eq!(files.take("r1"), None);
        assert!(
            zeronium_proto::redact::redact_command_output("pw=hunter2-hunter2 ok").contains("[redacted]"),
        );
    }

    #[test]
    fn refuses_missing_or_unknown_values() {
        let dir = tempfile::tempdir().unwrap();
        let files = SecretFiles::open(dir.path());
        let req = request(SecretLifetime::Temporary, &[("token", false)]);
        let empty = BTreeMap::from([("token".to_owned(), "   ".to_owned())]);
        assert!(files.save("r", &req, &empty).is_err());
        let unknown = BTreeMap::from([
            ("token".to_owned(), "abc".to_owned()),
            ("other".to_owned(), "x".to_owned()),
        ]);
        assert!(files.save("r", &req, &unknown).is_err());
        assert!(files.take("r").is_none());
    }

    #[test]
    fn forever_files_name_what_they_hold_and_survive_the_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let files = SecretFiles::open(dir.path());
        let kept = request(SecretLifetime::Forever, &[("token", false)]);
        let saved = files
            .save("k", &kept, &BTreeMap::from([("token".to_owned(), "ghp_kept_value".to_owned())]))
            .unwrap();
        let path = &saved["token"];
        assert!(path.starts_with(dir.path().join("secrets").join(FOREVER_DIR)));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("deploy-login-"));

        let temp = request(SecretLifetime::Temporary, &[("token", false)]);
        let old = files
            .save("t", &temp, &BTreeMap::from([("token".to_owned(), "short-lived-value".to_owned())]))
            .unwrap();
        let old = &old["token"];
        let past = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        std::fs::File::options().write(true).open(old).unwrap().set_modified(past).unwrap();
        files.sweep();
        assert!(!old.exists(), "a day-old temporary file is deleted");
        assert!(path.exists(), "a kept file stays");
    }

    #[test]
    fn checks_what_an_agent_asks_for() {
        let bare = checked_request(SecretRequest {
            label: " GitHub token ".into(),
            reason: "to open the PR".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(bare.label, "GitHub token");
        assert_eq!(bare.fields.len(), 1);
        assert_eq!(bare.fields[0].name, "value");
        assert_eq!(bare.lifetime, SecretLifetime::Temporary);

        let bad_url = SecretRequest {
            label: "x".into(),
            reason: "y".into(),
            url: Some("javascript:alert(1)".into()),
            ..Default::default()
        };
        assert!(checked_request(bad_url).is_err());
        let bad_name = SecretRequest {
            label: "x".into(),
            reason: "y".into(),
            fields: vec![SecretField { name: "1bad name".into(), label: "a".into(), ..Default::default() }],
            ..Default::default()
        };
        assert!(checked_request(bad_name).is_err());
    }
}
