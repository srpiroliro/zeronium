use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::HashMap;

use crate::parts::MessagePart;
use crate::schema::SessionMessageEntry;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptUpdate {
    #[serde(flatten)]
    pub frame: TranscriptFrame,
    #[serde(default)]
    pub context_usage: Option<zeronium_proto::ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_baseline: Option<TranscriptBaseline>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptBaseline {
    pub entries: HashMap<String, HashMap<String, usize>>,
}

impl TranscriptBaseline {
    pub fn covers(&self, entry: &SessionMessageEntry) -> bool {
        let Some(parts) = self.entries.get(&entry.id) else {
            return false;
        };
        entry.parts.iter().all(|part| {
            parts.get(part.id()).is_some_and(|&len| match part {
                MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } => {
                    len >= text.len()
                }
                _ => true,
            })
        })
    }

    pub fn capture<E: Borrow<SessionMessageEntry>>(entries: &[E]) -> Self {
        Self {
            entries: entries
                .iter()
                .map(Borrow::borrow)
                .map(|entry: &SessionMessageEntry| {
                    let parts = entry
                        .parts
                        .iter()
                        .map(|part| {
                            let len = match part {
                                MessagePart::Text { text, .. }
                                | MessagePart::Reasoning { text, .. } => text.len(),
                                _ => 0,
                            };
                            (part.id().to_owned(), len)
                        })
                        .collect();
                    (entry.id.clone(), parts)
                })
                .collect(),
        }
    }

    pub fn historical_entry(&self, entry: &SessionMessageEntry) -> Option<SessionMessageEntry> {
        let parts = self.entries.get(&entry.id)?;
        let mut historical = entry.clone();
        historical.parts.retain_mut(|part| {
            let Some(&len) = parts.get(part.id()) else {
                return false;
            };
            if let MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } = part {
                let mut end = len.min(text.len());
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
            }
            true
        });
        Some(historical)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptWindow {
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptWindowInfo {
    pub total: usize,
    pub start: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_input: Option<PendingInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInput {
    pub request_id: String,
    pub questions: Vec<zeronium_proto::UserInputQuestion>,
}

impl TranscriptWindow {
    pub fn tail(limit: usize) -> Self {
        Self {
            limit,
            offset: 0,
            after: None,
        }
    }

    pub fn after(id: impl Into<String>, limit: usize) -> Self {
        Self {
            limit,
            offset: 0,
            after: Some(id.into()),
        }
    }

    pub fn apply<'a, E: Borrow<SessionMessageEntry>>(
        &self,
        entries: &'a [E],
    ) -> (&'a [E], TranscriptWindowInfo) {
        let total = entries.len();
        let floor = self.after.as_ref().map_or(0, |id| {
            entries
                .iter()
                .rposition(|e| &e.borrow().id == id)
                .map_or(total, |at| at + 1)
        });
        let end = total.saturating_sub(self.offset).max(floor);
        let start = end.saturating_sub(self.limit).max(floor);
        (
            &entries[start..end],
            TranscriptWindowInfo {
                total,
                start,
                pending_input: pending_input(entries),
            },
        )
    }
}

fn pending_input<E: Borrow<SessionMessageEntry>>(entries: &[E]) -> Option<PendingInput> {
    entries.iter().rev().find_map(|entry| {
        entry.borrow().parts.iter().rev().find_map(|part| match part {
            MessagePart::Input {
                request_id,
                questions,
                resolved: false,
                ..
            } => Some(PendingInput {
                request_id: request_id.clone(),
                questions: questions.clone(),
            }),
            _ => None,
        })
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TranscriptFrame {
    Reset {
        reset: Vec<SessionMessageEntry>,
    },
    Delta {
        #[serde(default)]
        upsert: Vec<TranscriptUpsert>,
        #[serde(default)]
        append: Vec<TextAppend>,
        #[serde(default)]
        remove: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parts: Vec<PartPatch>,
        count: usize,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartPatch {
    pub entry: String,
    pub at: usize,
    pub part: MessagePart,
    pub len: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DiffOptions {
    pub part_patches: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptUpsert {
    pub after: Option<String>,
    pub entry: SessionMessageEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextAppend {
    pub entry: String,
    pub part: String,
    pub text: String,
    pub len: usize,
}

impl TranscriptFrame {
    pub fn reset<E: Borrow<SessionMessageEntry>>(entries: &[E]) -> Self {
        Self::Reset {
            reset: entries.iter().map(|e| e.borrow().clone()).collect(),
        }
    }

    pub fn is_empty_delta(&self) -> bool {
        matches!(
            self,
            Self::Delta { upsert, append, remove, parts, .. }
                if upsert.is_empty() && append.is_empty() && remove.is_empty() && parts.is_empty()
        )
    }
}

fn try_text_append(prev: &SessionMessageEntry, next: &SessionMessageEntry) -> Option<TextAppend> {
    if prev.id != next.id
        || prev.role != next.role
        || prev.created_at != next.created_at
        || prev.device_id != next.device_id
        || prev.status != next.status
        || prev.continuation_of != next.continuation_of
        || prev.parts.len() != next.parts.len()
    {
        return None;
    }
    let mut append = None;
    for (p, n) in prev.parts.iter().zip(&next.parts) {
        if p == n {
            continue;
        }
        let ((pid, pt), (nid, nt)) = match (p, n) {
            (MessagePart::Text { id: pid, text: pt }, MessagePart::Text { id: nid, text: nt })
            | (
                MessagePart::Reasoning { id: pid, text: pt },
                MessagePart::Reasoning { id: nid, text: nt },
            ) => ((pid, pt), (nid, nt)),
            _ => return None,
        };
        if pid != nid || !nt.starts_with(pt.as_str()) || append.is_some() {
            return None;
        }
        append = Some(TextAppend {
            entry: next.id.clone(),
            part: nid.clone(),
            text: nt[pt.len()..].to_string(),
            len: nt.len(),
        });
    }
    append
}

fn try_part_patches(prev: &SessionMessageEntry, next: &SessionMessageEntry) -> Option<Vec<PartPatch>> {
    if prev.id != next.id
        || prev.role != next.role
        || prev.created_at != next.created_at
        || prev.device_id != next.device_id
        || prev.status != next.status
        || prev.continuation_of != next.continuation_of
        || prev.duration_ms != next.duration_ms
        || next.parts.len() < prev.parts.len()
    {
        return None;
    }
    let mut patches = Vec::new();
    for (at, n) in next.parts.iter().enumerate() {
        match prev.parts.get(at) {
            Some(p) if p == n => {}
            Some(p) if p.id() != n.id() => return None,
            _ => patches.push(PartPatch {
                entry: next.id.clone(),
                at,
                part: n.clone(),
                len: next.parts.len(),
            }),
        }
    }
    Some(patches)
}

pub fn diff_transcript<E: Borrow<SessionMessageEntry>>(prev: &[E], next: &[E]) -> TranscriptFrame {
    diff_transcript_with(prev, next, DiffOptions::default())
}

pub fn diff_transcript_with<E: Borrow<SessionMessageEntry>>(
    prev: &[E],
    next: &[E],
    options: DiffOptions,
) -> TranscriptFrame {
    let prev: Vec<&SessionMessageEntry> = prev.iter().map(Borrow::borrow).collect();
    let next: Vec<&SessionMessageEntry> = next.iter().map(Borrow::borrow).collect();
    let prev_by_id: std::collections::HashMap<&str, (usize, &SessionMessageEntry)> = prev
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), (i, *e)))
        .collect();
    let next_ids: std::collections::HashSet<&str> = next.iter().map(|e| e.id.as_str()).collect();

    let remove: Vec<String> = prev
        .iter()
        .filter(|e| !next_ids.contains(e.id.as_str()))
        .map(|e| e.id.clone())
        .collect();

    let mut upsert = Vec::new();
    let mut append = Vec::new();
    let mut parts = Vec::new();
    for (i, entry) in next.iter().copied().enumerate() {
        let after = i.checked_sub(1).map(|p| next[p].id.as_str());
        match prev_by_id.get(entry.id.as_str()) {
            Some((prev_ix, prev_entry)) => {
                let prev_after = prev_ix.checked_sub(1).map(|p| prev[p].id.as_str());
                let same = std::ptr::eq(*prev_entry, entry) || *prev_entry == entry;
                if same && prev_after == after {
                    continue;
                }
                if prev_after == after
                    && let Some(text_append) = try_text_append(prev_entry, entry)
                {
                    append.push(text_append);
                    continue;
                }
                if options.part_patches
                    && prev_after == after
                    && let Some(patches) = try_part_patches(prev_entry, entry)
                {
                    parts.extend(patches);
                    continue;
                }
                upsert.push(TranscriptUpsert {
                    after: after.map(str::to_string),
                    entry: entry.clone(),
                });
            }
            None => upsert.push(TranscriptUpsert {
                after: after.map(str::to_string),
                entry: entry.clone(),
            }),
        }
    }

    if upsert.len() * 2 >= next.len().max(1) && next.len() > 4 {
        return TranscriptFrame::reset(&next);
    }
    TranscriptFrame::Delta {
        upsert,
        append,
        remove,
        parts,
        count: next.len(),
    }
}

struct Fnv(u64);

impl Fnv {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn len(&mut self, len: usize) {
        self.bytes(&(len as u64).to_le_bytes());
    }
}

trait FnvSink {
    fn write_bytes(&mut self, bytes: &[u8]);

    fn write_len(&mut self, len: usize) {
        self.write_bytes(&(len as u64).to_le_bytes());
    }

    fn write_null(&mut self) {
        self.write_bytes(&[0]);
    }

    fn write_bool(&mut self, b: bool) {
        self.write_bytes(&[1, u8::from(b)]);
    }

    fn write_number_bytes(&mut self, ascii: &[u8]) {
        self.write_bytes(&[2]);
        self.write_len(ascii.len());
        self.write_bytes(ascii);
    }

    fn write_i64(&mut self, v: i64) {
        let mut buf = [0u8; 24];
        let s = fmt_i64(v, &mut buf);
        self.write_number_bytes(s);
    }

    fn write_u64(&mut self, v: u64) {
        let mut buf = [0u8; 24];
        let s = fmt_u64(v, &mut buf);
        self.write_number_bytes(s);
    }

    fn write_str(&mut self, s: &str) {
        self.write_bytes(&[3]);
        self.write_len(s.len());
        self.write_bytes(s.as_bytes());
    }

    fn write_array_header(&mut self, len: usize) {
        self.write_bytes(&[4]);
        self.write_len(len);
    }

    fn write_object_header(&mut self, len: usize) {
        self.write_bytes(&[5]);
        self.write_len(len);
    }

    fn write_key(&mut self, key: &str) {
        self.write_len(key.len());
        self.write_bytes(key.as_bytes());
    }
}

impl FnvSink for Fnv {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.bytes(bytes);
    }
}

impl FnvSink for Vec<u8> {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

fn fmt_u64(mut v: u64, buf: &mut [u8; 24]) -> &[u8] {
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
        return &buf[i..];
    }
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    &buf[i..]
}

fn fmt_i64(v: i64, buf: &mut [u8; 24]) -> &[u8] {
    if v >= 0 {
        return fmt_u64(v as u64, buf);
    }
    let abs = v.unsigned_abs();
    let len = fmt_u64(abs, buf).len();
    let start = buf.len() - len - 1;
    buf[start] = b'-';
    &buf[start..]
}

fn fmt_u128(mut v: u128, buf: &mut [u8; 40]) -> &[u8] {
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
        return &buf[i..];
    }
    while v > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    &buf[i..]
}

fn fmt_i128(v: i128, buf: &mut [u8; 40]) -> &[u8] {
    if v >= 0 {
        return fmt_u128(v as u128, buf);
    }
    let abs = v.unsigned_abs();
    let len = fmt_u128(abs, buf).len();
    let start = buf.len() - len - 1;
    buf[start] = b'-';
    &buf[start..]
}

#[derive(Debug)]
struct FnvSerError(String);

impl std::fmt::Display for FnvSerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FnvSerError {}

impl serde::ser::Error for FnvSerError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

struct FnvSerializer<'a, S: FnvSink> {
    sink: &'a mut S,
}

enum SeqSer<'a, S: FnvSink> {
    Streaming {
        sink: &'a mut S,
    },
    Buffered {
        sink: &'a mut S,
        buf: Vec<u8>,
        count: usize,
    },
}

impl<S: FnvSink> serde::ser::SerializeSeq for SeqSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        match self {
            SeqSer::Streaming { sink } => value.serialize(FnvSerializer { sink: *sink }),
            SeqSer::Buffered { buf, count, .. } => {
                *count += 1;
                value.serialize(FnvSerializer { sink: buf })
            }
        }
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        match self {
            SeqSer::Streaming { .. } => Ok(()),
            SeqSer::Buffered { sink, buf, count } => {
                sink.write_array_header(count);
                sink.write_bytes(&buf);
                Ok(())
            }
        }
    }
}

impl<S: FnvSink> serde::ser::SerializeTuple for SeqSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        serde::ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        serde::ser::SerializeSeq::end(self)
    }
}

impl<S: FnvSink> serde::ser::SerializeTupleStruct for SeqSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        serde::ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        serde::ser::SerializeSeq::end(self)
    }
}

impl<S: FnvSink> serde::ser::SerializeTupleVariant for SeqSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        serde::ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        serde::ser::SerializeSeq::end(self)
    }
}

struct MapKeySerializer;

impl serde::Serializer for MapKeySerializer {
    type Ok = String;
    type Error = FnvSerError;
    type SerializeSeq = serde::ser::Impossible<String, FnvSerError>;
    type SerializeTuple = serde::ser::Impossible<String, FnvSerError>;
    type SerializeTupleStruct = serde::ser::Impossible<String, FnvSerError>;
    type SerializeTupleVariant = serde::ser::Impossible<String, FnvSerError>;
    type SerializeMap = serde::ser::Impossible<String, FnvSerError>;
    type SerializeStruct = serde::ser::Impossible<String, FnvSerError>;
    type SerializeStructVariant = serde::ser::Impossible<String, FnvSerError>;

    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        Ok(if v { "true" } else { "false" }.to_owned())
    }
    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_i128(self, v: i128) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_u128(self, v: u128) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_f32(self, _v: f32) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_f64(self, _v: f64) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_string())
    }
    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        Ok(v.to_owned())
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        Ok(variant.to_owned())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        Err(FnvSerError("key must be a string".into()))
    }
}

struct MapSer<'a, S: FnvSink> {
    sink: &'a mut S,
    entries: Vec<(std::borrow::Cow<'static, str>, usize, usize)>,
    buf: Vec<u8>,
    current_key: Option<std::borrow::Cow<'static, str>>,
}

impl<'a, S: FnvSink> MapSer<'a, S> {
    fn new(sink: &'a mut S, len: Option<usize>) -> Self {
        Self {
            sink,
            entries: Vec::with_capacity(len.unwrap_or(4)),
            buf: Vec::new(),
            current_key: None,
        }
    }

    fn finish(mut self) -> Result<(), FnvSerError> {
        if self.entries.len() > 1 {
            let strictly_sorted = self.entries.windows(2).all(|w| w[0].0 < w[1].0);
            if !strictly_sorted {
                self.entries.sort_by(|a, b| a.0.cmp(&b.0));
                // Match serde_json::Map::insert last-wins semantics for duplicate keys.
                let mut write = 0usize;
                for read in 0..self.entries.len() {
                    if write > 0 && self.entries[write - 1].0 == self.entries[read].0 {
                        self.entries[write - 1] = self.entries[read].clone();
                    } else {
                        if write != read {
                            self.entries.swap(write, read);
                        }
                        write += 1;
                    }
                }
                self.entries.truncate(write);
            }
        }
        self.sink.write_object_header(self.entries.len());
        for (key, start, end) in &self.entries {
            self.sink.write_key(key);
            self.sink.write_bytes(&self.buf[*start..*end]);
        }
        Ok(())
    }
}

impl<S: FnvSink> serde::ser::SerializeMap for MapSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        let key = key.serialize(MapKeySerializer)?;
        self.current_key = Some(std::borrow::Cow::Owned(key));
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        let Some(key) = self.current_key.take() else {
            return Err(FnvSerError("serialize_value called before serialize_key".into()));
        };
        let start = self.buf.len();
        value.serialize(FnvSerializer { sink: &mut self.buf })?;
        let end = self.buf.len();
        self.entries.push((key, start, end));
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.finish()
    }
}

impl<S: FnvSink> serde::ser::SerializeStruct for MapSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let start = self.buf.len();
        value.serialize(FnvSerializer { sink: &mut self.buf })?;
        let end = self.buf.len();
        self.entries
            .push((std::borrow::Cow::Borrowed(key), start, end));
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.finish()
    }
}

impl<S: FnvSink> serde::ser::SerializeStructVariant for MapSer<'_, S> {
    type Ok = ();
    type Error = FnvSerError;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        serde::ser::SerializeStruct::serialize_field(self, key, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        self.finish()
    }
}

impl<'a, S: FnvSink> serde::Serializer for FnvSerializer<'a, S> {
    type Ok = ();
    type Error = FnvSerError;
    type SerializeSeq = SeqSer<'a, S>;
    type SerializeTuple = SeqSer<'a, S>;
    type SerializeTupleStruct = SeqSer<'a, S>;
    type SerializeTupleVariant = SeqSer<'a, S>;
    type SerializeMap = MapSer<'a, S>;
    type SerializeStruct = MapSer<'a, S>;
    type SerializeStructVariant = MapSer<'a, S>;

    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        self.sink.write_bool(v);
        Ok(())
    }
    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        self.sink.write_i64(i64::from(v));
        Ok(())
    }
    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        self.sink.write_i64(i64::from(v));
        Ok(())
    }
    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        self.sink.write_i64(i64::from(v));
        Ok(())
    }
    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        self.sink.write_i64(v);
        Ok(())
    }
    fn serialize_i128(self, v: i128) -> Result<Self::Ok, Self::Error> {
        let mut buf = [0u8; 40];
        self.sink.write_number_bytes(fmt_i128(v, &mut buf));
        Ok(())
    }
    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        self.sink.write_u64(u64::from(v));
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        self.sink.write_u64(u64::from(v));
        Ok(())
    }
    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        self.sink.write_u64(u64::from(v));
        Ok(())
    }
    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        self.sink.write_u64(v);
        Ok(())
    }
    fn serialize_u128(self, v: u128) -> Result<Self::Ok, Self::Error> {
        let mut buf = [0u8; 40];
        self.sink.write_number_bytes(fmt_u128(v, &mut buf));
        Ok(())
    }
    fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
        self.serialize_f64(f64::from(v))
    }
    fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
        match serde_json::Number::from_f64(v) {
            Some(n) => {
                let s = n.to_string();
                self.sink.write_number_bytes(s.as_bytes());
            }
            None => self.sink.write_null(),
        }
        Ok(())
    }
    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        let mut buf = [0u8; 4];
        self.sink.write_str(v.encode_utf8(&mut buf));
        Ok(())
    }
    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        self.sink.write_str(v);
        Ok(())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
        self.sink.write_array_header(v.len());
        for &b in v {
            self.sink.write_u64(u64::from(b));
        }
        Ok(())
    }
    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        self.sink.write_null();
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        self.sink.write_null();
        Ok(())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Self::Error> {
        self.sink.write_null();
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        self.sink.write_str(variant);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        self.sink.write_object_header(1);
        self.sink.write_key(variant);
        value.serialize(self)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        match len {
            Some(n) => {
                self.sink.write_array_header(n);
                Ok(SeqSer::Streaming { sink: self.sink })
            }
            None => Ok(SeqSer::Buffered {
                sink: self.sink,
                buf: Vec::new(),
                count: 0,
            }),
        }
    }
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.sink.write_array_header(len);
        Ok(SeqSer::Streaming { sink: self.sink })
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.sink.write_array_header(len);
        Ok(SeqSer::Streaming { sink: self.sink })
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.sink.write_object_header(1);
        self.sink.write_key(variant);
        self.sink.write_array_header(len);
        Ok(SeqSer::Streaming { sink: self.sink })
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        Ok(MapSer::new(self.sink, len))
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(MapSer::new(self.sink, Some(len)))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.sink.write_object_header(1);
        self.sink.write_key(variant);
        Ok(MapSer::new(self.sink, Some(len)))
    }
}

fn feed_part(part: &MessagePart, h: &mut Fnv) -> Result<(), FnvSerError> {
    use crate::parts::{SubagentStatus, ToolDiffStat};
    match part {
        MessagePart::Text { id, text } => {
            h.write_object_header(3);
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("text");
            h.write_key("text");
            h.write_str(text);
        }
        MessagePart::Reasoning { id, text } => {
            h.write_object_header(3);
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("reasoning");
            h.write_key("text");
            h.write_str(text);
        }
        MessagePart::Image {
            id,
            path,
            name,
            mime_type,
        } => {
            h.write_object_header(5);
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("image");
            h.write_key("mimeType");
            h.write_str(mime_type);
            h.write_key("name");
            h.write_str(name);
            h.write_key("path");
            h.write_str(path);
        }
        MessagePart::Visual { id, path, title } => {
            h.write_object_header(4);
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("visual");
            h.write_key("path");
            h.write_str(path);
            h.write_key("title");
            h.write_str(title);
        }
        MessagePart::Error { id, message } => {
            h.write_object_header(3);
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("error");
            h.write_key("message");
            h.write_str(message);
        }
        MessagePart::Fork {
            id,
            source_chat_id,
            source_title,
        } => {
            h.write_object_header(4);
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("fork");
            h.write_key("sourceChatId");
            h.write_str(source_chat_id);
            h.write_key("sourceTitle");
            h.write_str(source_title);
        }
        MessagePart::Switch {
            id,
            from,
            to,
            from_harness,
            to_harness,
        } => {
            let len = 4
                + usize::from(from_harness.is_some())
                + usize::from(to_harness.is_some());
            h.write_object_header(len);
            h.write_key("from");
            h.write_str(from);
            if let Some(fh) = from_harness {
                h.write_key("fromHarness");
                h.write_str(fh);
            }
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("switch");
            h.write_key("to");
            h.write_str(to);
            if let Some(th) = to_harness {
                h.write_key("toHarness");
                h.write_str(th);
            }
        }
        MessagePart::Input {
            id,
            request_id,
            questions,
            resolved,
            answers,
        } => {
            let len = 5 + usize::from(answers.is_some());
            h.write_object_header(len);
            if let Some(answers) = answers {
                h.write_key("answers");
                answers.serialize(FnvSerializer { sink: h })?;
            }
            h.write_key("id");
            h.write_str(id);
            h.write_key("kind");
            h.write_str("input");
            h.write_key("questions");
            questions.serialize(FnvSerializer { sink: h })?;
            h.write_key("requestId");
            h.write_str(request_id);
            h.write_key("resolved");
            h.write_bool(*resolved);
        }
        MessagePart::Tool {
            id,
            call,
            is_error,
            resolved,
            output,
            diff,
            output_ref,
            output_bytes,
            diff_ref,
            diff_stats,
            subagent_ref,
            subagent_status,
            subagent_tail,
            preview_paths,
            exit_code,
            output_truncated,
            output_lines,
            review,
            chats,
            privacy_suppressed,
            execution_key,
        } => {
            let len = 5
                + usize::from(!chats.is_empty())
                + usize::from(diff.is_some())
                + usize::from(diff_ref.is_some())
                + usize::from(diff_stats.is_some())
                + usize::from(execution_key.is_some())
                + usize::from(exit_code.is_some())
                + usize::from(output.is_some())
                + usize::from(output_bytes.is_some())
                + usize::from(output_lines.is_some())
                + usize::from(output_ref.is_some())
                + usize::from(*output_truncated)
                + usize::from(!preview_paths.is_empty())
                + usize::from(*privacy_suppressed)
                + usize::from(review.is_some())
                + usize::from(subagent_ref.is_some())
                + usize::from(subagent_status.is_some())
                + usize::from(subagent_tail.is_some());
            h.write_object_header(len);
            h.write_key("call");
            call.serialize(FnvSerializer { sink: h })?;
            if !chats.is_empty() {
                h.write_key("chats");
                h.write_array_header(chats.len());
                for c in chats {
                    h.write_str(c);
                }
            }
            if let Some(diff) = diff {
                h.write_key("diff");
                diff.serialize(FnvSerializer { sink: h })?;
            }
            if let Some(diff_ref) = diff_ref {
                h.write_key("diffRef");
                h.write_str(diff_ref);
            }
            if let Some(diff_stats) = diff_stats {
                h.write_key("diffStats");
                h.write_array_header(diff_stats.len());
                for ToolDiffStat {
                    path,
                    additions,
                    deletions,
                } in diff_stats
                {
                    h.write_object_header(3);
                    h.write_key("additions");
                    h.write_u64(*additions);
                    h.write_key("deletions");
                    h.write_u64(*deletions);
                    h.write_key("path");
                    h.write_str(path);
                }
            }
            if let Some(execution_key) = execution_key {
                h.write_key("executionKey");
                h.write_str(execution_key);
            }
            if let Some(exit_code) = exit_code {
                h.write_key("exitCode");
                h.write_i64(i64::from(*exit_code));
            }
            h.write_key("id");
            h.write_str(id);
            h.write_key("isError");
            h.write_bool(*is_error);
            h.write_key("kind");
            h.write_str("tool");
            if let Some(output) = output {
                h.write_key("output");
                h.write_str(output);
            }
            if let Some(output_bytes) = output_bytes {
                h.write_key("outputBytes");
                h.write_u64(*output_bytes);
            }
            if let Some(output_lines) = output_lines {
                h.write_key("outputLines");
                h.write_u64(*output_lines);
            }
            if let Some(output_ref) = output_ref {
                h.write_key("outputRef");
                h.write_str(output_ref);
            }
            if *output_truncated {
                h.write_key("outputTruncated");
                h.write_bool(true);
            }
            if !preview_paths.is_empty() {
                h.write_key("previewPaths");
                h.write_array_header(preview_paths.len());
                for p in preview_paths {
                    h.write_str(p);
                }
            }
            if *privacy_suppressed {
                h.write_key("privacySuppressed");
                h.write_bool(true);
            }
            h.write_key("resolved");
            h.write_bool(*resolved);
            if let Some(review) = review {
                h.write_key("review");
                review.serialize(FnvSerializer { sink: h })?;
            }
            if let Some(subagent_ref) = subagent_ref {
                h.write_key("subagentRef");
                h.write_str(subagent_ref);
            }
            if let Some(subagent_status) = subagent_status {
                h.write_key("subagentStatus");
                h.write_str(match subagent_status {
                    SubagentStatus::Running => "running",
                    SubagentStatus::Done => "done",
                    SubagentStatus::Failed => "failed",
                });
            }
            if let Some(subagent_tail) = subagent_tail {
                h.write_key("subagentTail");
                h.write_str(subagent_tail);
            }
        }
    }
    Ok(())
}

fn feed_entry(entry: &SessionMessageEntry, h: &mut Fnv) -> Result<(), FnvSerError> {
    use crate::parts::MessageStatus;
    use crate::schema::MessageRole;
    let SessionMessageEntry {
        id,
        role,
        parts,
        created_at,
        device_id,
        status,
        continuation_of,
        duration_ms,
        citations,
    } = entry;
    let len = 5
        + usize::from(!citations.is_empty())
        + usize::from(continuation_of.is_some())
        + usize::from(duration_ms.is_some())
        + usize::from(status.is_some());
    h.write_object_header(len);
    if !citations.is_empty() {
        h.write_key("citations");
        citations.serialize(FnvSerializer { sink: h })?;
    }
    if let Some(continuation_of) = continuation_of {
        h.write_key("continuationOf");
        h.write_str(continuation_of);
    }
    h.write_key("createdAt");
    h.write_i64(*created_at);
    h.write_key("deviceId");
    h.write_str(device_id);
    if let Some(duration_ms) = duration_ms {
        h.write_key("durationMs");
        h.write_i64(*duration_ms);
    }
    h.write_key("id");
    h.write_str(id);
    h.write_key("parts");
    h.write_array_header(parts.len());
    for part in parts {
        feed_part(part, h)?;
    }
    h.write_key("role");
    h.write_str(match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::System => "system",
    });
    if let Some(status) = status {
        h.write_key("status");
        h.write_str(match status {
            MessageStatus::Streaming => "streaming",
            MessageStatus::Complete => "complete",
            MessageStatus::Aborted => "aborted",
        });
    }
    Ok(())
}

pub fn entry_sum(json: &serde_json::Value) -> u64 {
    fn feed(json: &serde_json::Value, h: &mut Fnv) {
        use serde_json::Value;
        match json {
            Value::Null => h.bytes(&[0]),
            Value::Bool(b) => h.bytes(&[1, u8::from(*b)]),
            Value::Number(n) => {
                let n = n.to_string();
                h.bytes(&[2]);
                h.len(n.len());
                h.bytes(n.as_bytes());
            }
            Value::String(s) => {
                h.bytes(&[3]);
                h.len(s.len());
                h.bytes(s.as_bytes());
            }
            Value::Array(items) => {
                h.bytes(&[4]);
                h.len(items.len());
                items.iter().for_each(|item| feed(item, h));
            }
            Value::Object(fields) => {
                h.bytes(&[5]);
                h.len(fields.len());
                let mut keys: Vec<&String> = fields.keys().collect();
                keys.sort();
                for key in keys {
                    h.len(key.len());
                    h.bytes(key.as_bytes());
                    feed(&fields[key], h);
                }
            }
        }
    }
    let mut h = Fnv::new();
    feed(json, &mut h);
    h.0
}

pub fn order_sum<'a>(ids: impl IntoIterator<Item = &'a str>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for id in ids {
        for byte in id.as_bytes().iter().chain(&[0u8]) {
            h ^= u64::from(*byte);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

pub fn entry_sum_of(entry: &SessionMessageEntry) -> u64 {
    let mut h = Fnv::new();
    match feed_entry(entry, &mut h) {
        Ok(()) => h.0,
        Err(_) => 0,
    }
}

pub fn delta_from_known<E: Borrow<SessionMessageEntry>>(
    known: &[(String, u64)],
    next: &[E],
) -> TranscriptFrame {
    let next: Vec<&SessionMessageEntry> = next.iter().map(Borrow::borrow).collect();
    let known_at: HashMap<&str, (usize, u64)> = known
        .iter()
        .enumerate()
        .map(|(i, (id, sum))| (id.as_str(), (i, *sum)))
        .collect();
    let next_ids: std::collections::HashSet<&str> = next.iter().map(|e| e.id.as_str()).collect();
    let both_known = known.iter().map(|(id, _)| id.as_str()).filter(|id| next_ids.contains(id));
    let both_next = next.iter().map(|e| e.id.as_str()).filter(|id| known_at.contains_key(id));
    if !both_known.eq(both_next) {
        return TranscriptFrame::reset(&next);
    }
    let remove: Vec<String> = known
        .iter()
        .filter(|(id, _)| !next_ids.contains(id.as_str()))
        .map(|(id, _)| id.clone())
        .collect();
    let mut upsert = Vec::new();
    for (i, entry) in next.iter().copied().enumerate() {
        let after = i.checked_sub(1).map(|p| next[p].id.as_str());
        if let Some((at, sum)) = known_at.get(entry.id.as_str()) {
            let known_after = at.checked_sub(1).map(|p| known[p].0.as_str());
            if known_after == after && *sum == entry_sum_of(entry) {
                continue;
            }
        }
        upsert.push(TranscriptUpsert { after: after.map(str::to_string), entry: entry.clone() });
    }
    if upsert.len() * 2 >= next.len().max(1) && next.len() > 4 {
        return TranscriptFrame::reset(&next);
    }
    TranscriptFrame::Delta { upsert, append: Vec::new(), remove, parts: Vec::new(), count: next.len() }
}

pub fn tail_since_known<E: Borrow<SessionMessageEntry>>(
    known: &[(String, u64)],
    tail: &[E],
) -> (Vec<SessionMessageEntry>, Vec<(String, u64)>) {
    let tail: Vec<&SessionMessageEntry> = tail.iter().map(Borrow::borrow).collect();
    let mut known_at: HashMap<&str, usize> = HashMap::with_capacity(known.len());
    for (i, (id, _)) in known.iter().enumerate() {
        known_at.entry(id.as_str()).or_insert(i);
    }
    let last_held = tail.iter().rposition(|e| known_at.contains_key(e.id.as_str()));
    let mut sent = Vec::new();
    let mut changed: Vec<(usize, u64)> = Vec::new();
    let mut added: Vec<(String, u64)> = Vec::new();
    for (i, entry) in tail.iter().copied().enumerate() {
        match known_at.get(entry.id.as_str()) {
            Some(&at) => {
                let sum = entry_sum_of(entry);
                if sum != known[at].1 {
                    changed.push((at, sum));
                    sent.push(entry.clone());
                }
            }
            None if last_held.is_none_or(|held| i > held)
                && !added.iter().any(|(id, _)| *id == entry.id) =>
            {
                added.push((entry.id.clone(), entry_sum_of(entry)));
                sent.push(entry.clone());
            }
            None => {}
        }
    }
    let mut holds = known.to_vec();
    for (at, sum) in changed {
        holds[at].1 = sum;
    }
    holds.extend(added);
    (sent, holds)
}

#[derive(Debug, thiserror::Error)]
#[error("transcript delta desync: {0}")]
pub struct TranscriptDesync(pub String);

pub fn apply_transcript_frame(
    current: &mut Vec<SessionMessageEntry>,
    frame: TranscriptFrame,
) -> Result<(), TranscriptDesync> {
    match frame {
        TranscriptFrame::Reset { reset } => {
            *current = reset;
            Ok(())
        }
        TranscriptFrame::Delta {
            upsert,
            append,
            remove,
            parts,
            count,
        } => {
            if !remove.is_empty() {
                let gone: std::collections::HashSet<&str> =
                    remove.iter().map(String::as_str).collect();
                current.retain(|e| !gone.contains(e.id.as_str()));
            }
            for TranscriptUpsert { after, entry } in upsert {
                if let Some(existing) = current.iter().position(|e| e.id == entry.id) {
                    current.remove(existing);
                }
                let at = match &after {
                    None => 0,
                    Some(anchor) => match current.iter().position(|e| &e.id == anchor) {
                        Some(ix) => ix + 1,
                        None => {
                            return Err(TranscriptDesync(format!("missing anchor {anchor}")));
                        }
                    },
                };
                current.insert(at, entry);
            }
            for TextAppend {
                entry,
                part,
                text,
                len,
            } in append
            {
                let Some(target) = current.iter_mut().find(|e| e.id == entry) else {
                    return Err(TranscriptDesync(format!("missing append entry {entry}")));
                };
                let tail = target.parts.iter_mut().find_map(|p| match p {
                    MessagePart::Text { id, text } | MessagePart::Reasoning { id, text }
                        if *id == part =>
                    {
                        Some(text)
                    }
                    _ => None,
                });
                let Some(tail) = tail else {
                    return Err(TranscriptDesync(format!("missing append part {part}")));
                };
                tail.push_str(&text);
                if tail.len() != len {
                    return Err(TranscriptDesync(format!(
                        "append length mismatch on {entry}#{part}: have {}, expected {len}",
                        tail.len()
                    )));
                }
            }
            for PartPatch {
                entry,
                at,
                part,
                len,
            } in parts
            {
                let Some(target) = current.iter_mut().find(|e| e.id == entry) else {
                    return Err(TranscriptDesync(format!("missing patch entry {entry}")));
                };
                let have = target.parts.len();
                if at < have && target.parts[at].id() == part.id() {
                    target.parts[at] = part;
                } else if at == have {
                    target.parts.push(part);
                } else {
                    return Err(TranscriptDesync(format!(
                        "patch out of place on {entry}#{at}"
                    )));
                }
                if target.parts.len() > len {
                    return Err(TranscriptDesync(format!(
                        "patch length mismatch on {entry}: have {}, expected {len}",
                        target.parts.len()
                    )));
                }
            }
            if current.len() != count {
                return Err(TranscriptDesync(format!(
                    "count mismatch: have {}, expected {count}",
                    current.len()
                )));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parts::MessagePart;
    use crate::schema::MessageRole;

    fn entry(id: &str, text: &str) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.into(),
            role: MessageRole::Assistant,
            parts: vec![MessagePart::Text {
                id: "t0".into(),
                text: text.into(),
            }],
            created_at: 0,
            device_id: "dev".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        }
    }

    fn apply(prev: &[SessionMessageEntry], next: &[SessionMessageEntry]) {
        let frame = diff_transcript(prev, next);
        let json = serde_json::to_value(&frame).unwrap();
        let frame: TranscriptFrame = serde_json::from_value(json).unwrap();
        let mut current = prev.to_vec();
        apply_transcript_frame(&mut current, frame).unwrap();
        assert_eq!(&current, next);
    }

    #[test]
    fn a_reader_with_a_kept_copy_gets_what_changed() {
        let was: Vec<_> = (0..40).map(|i| entry(&format!("e{i}"), &format!("words {i}"))).collect();
        let sent = serde_json::to_value(TranscriptFrame::reset(&was)).unwrap();
        let known: Vec<(String, u64)> = sent["reset"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["id"].as_str().unwrap().to_owned(), entry_sum(e)))
            .collect();
        let mut now = was.clone();
        now[3] = entry("e3", "words 3, edited");
        now.remove(10);
        now.insert(20, entry("new-mid", "landed between"));
        now.push(entry("new-end", "the newest"));
        let frame = delta_from_known(&known, &now);
        let TranscriptFrame::Delta { upsert, remove, .. } = &frame else {
            panic!("expected a delta, got a reset");
        };
        let ids: Vec<&str> = upsert.iter().map(|u| u.entry.id.as_str()).collect();
        assert_eq!(ids, ["e3", "e11", "new-mid", "e21", "new-end"]);
        assert_eq!(remove, &["e10".to_owned()]);
        let frame: TranscriptFrame =
            serde_json::from_value(serde_json::to_value(&frame).unwrap()).unwrap();
        let mut current = was.clone();
        apply_transcript_frame(&mut current, frame).unwrap();
        assert_eq!(current, now);
        assert!(delta_from_known(&known, &was).is_empty_delta());
        let strangers: Vec<_> = known.iter().map(|(id, _)| (id.clone(), 7)).collect();
        assert!(matches!(delta_from_known(&strangers, &now), TranscriptFrame::Reset { .. }));
    }

    const PINNED_SUM: u64 = 0xec67_0b99_244f_a276;

    #[test]
    fn a_reader_holding_rows_in_another_order_gets_them_whole() {
        let row = |id: &str| entry(id, id);
        let sums = |rows: &[SessionMessageEntry]| -> Vec<(String, u64)> {
            rows.iter().map(|e| (e.id.clone(), entry_sum_of(e))).collect()
        };
        let held = [row("A"), row("B"), row("C"), row("P"), row("X")];
        let engine = [row("A"), row("P"), row("X"), row("B"), row("C")];
        assert!(matches!(delta_from_known(&sums(&held), &engine), TranscriptFrame::Reset { .. }));
        let held: Vec<_> = (0..20).map(|i| row(&format!("r{i}"))).collect();
        let mut engine = held.clone();
        engine.remove(7);
        engine.insert(3, row("N"));
        let frame = delta_from_known(&sums(&held), &engine);
        assert!(matches!(frame, TranscriptFrame::Delta { .. }));
        let mut current = held.clone();
        apply_transcript_frame(&mut current, frame).unwrap();
        assert_eq!(current, engine);
        assert_eq!(
            order_sum(current.iter().map(|e| e.id.as_str())),
            order_sum(engine.iter().map(|e| e.id.as_str()))
        );
        assert_ne!(order_sum(["A", "B"]), order_sum(["B", "A"]));
        assert_ne!(order_sum(["AB"]), order_sum(["A", "B"]));
        assert_eq!(order_sum(["a", "b"]), ORDER_PINNED);
    }

    const ORDER_PINNED: u64 = 0xab40_d782_0d40_8076;

    #[test]
    fn an_entry_sum_ignores_field_order() {
        let a: serde_json::Value = serde_json::from_str(r#"{"id":"x","n":1.5,"p":[{"k":"t","v":null}]}"#).unwrap();
        let b: serde_json::Value = serde_json::from_str(r#"{"p":[{"v":null,"k":"t"}],"n":1.5,"id":"x"}"#).unwrap();
        let c: serde_json::Value = serde_json::from_str(r#"{"p":[{"v":null,"k":"u"}],"n":1.5,"id":"x"}"#).unwrap();
        assert_eq!(entry_sum(&a), entry_sum(&b));
        assert_ne!(entry_sum(&a), entry_sum(&c));
        assert_eq!(entry_sum(&a), PINNED_SUM);
    }

    #[test]
    fn append_and_edit_round_trip() {
        let a = entry("a", "hello");
        let b0 = entry("b", "wor");
        let b1 = entry("b", "world");
        apply(&[], &[a.clone()]);
        apply(&[a.clone()], &[a.clone(), b0.clone()]);
        apply(&[a.clone(), b0], &[a, b1]);
    }

    #[test]
    fn remove_and_mid_insert_round_trip() {
        let a = entry("a", "1");
        let b = entry("b", "2");
        let c = entry("c", "3");
        apply(&[a.clone(), b.clone(), c.clone()], &[a.clone(), c.clone()]);
        apply(&[a.clone(), c.clone()], &[a, b, c]);
    }

    #[test]
    fn streaming_tick_is_a_text_append() {
        let a = entry("a", "prompt");
        let b0 = entry("b", "streaming…");
        let b1 = entry("b", "streaming… more");
        let frame = diff_transcript(&[a.clone(), b0.clone()], &[a.clone(), b1.clone()]);
        match &frame {
            TranscriptFrame::Delta {
                upsert,
                append,
                remove,
                ..
            } => {
                assert!(upsert.is_empty());
                assert_eq!(append.len(), 1);
                assert_eq!(append[0].text, " more");
                assert!(remove.is_empty());
            }
            other => panic!("expected delta, got {other:?}"),
        }
        apply(&[a.clone(), b0], &[a, b1]);
    }

    #[test]
    fn streaming_reasoning_tick_is_a_text_append() {
        let mut b0 = entry("b", "prompt");
        b0.parts = vec![MessagePart::Reasoning {
            id: "r0".into(),
            text: "thinking".into(),
        }];
        let mut b1 = b0.clone();
        b1.parts = vec![MessagePart::Reasoning {
            id: "r0".into(),
            text: "thinking more".into(),
        }];
        let frame = diff_transcript(std::slice::from_ref(&b0), std::slice::from_ref(&b1));
        match &frame {
            TranscriptFrame::Delta { upsert, append, .. } => {
                assert!(upsert.is_empty(), "reasoning growth must ride the hot path");
                assert_eq!(append.len(), 1);
                assert_eq!(append[0].text, " more");
            }
            other => panic!("expected delta, got {other:?}"),
        }
        apply(&[b0], &[b1]);
    }

    #[test]
    fn non_append_change_falls_back_to_upsert() {
        let b0 = entry("b", "draft text");
        let b1 = entry("b", "final");
        let frame = diff_transcript(&[b0.clone()], &[b1.clone()]);
        match &frame {
            TranscriptFrame::Delta { upsert, append, .. } => {
                assert_eq!(upsert.len(), 1);
                assert!(append.is_empty());
            }
            other => panic!("expected delta, got {other:?}"),
        }
        apply(&[b0], &[b1]);
    }

    #[test]
    fn append_length_mismatch_is_desync() {
        let frame = TranscriptFrame::Delta {
            upsert: vec![],
            append: vec![TextAppend {
                entry: "a".into(),
                part: "t0".into(),
                text: "x".into(),
                len: 99,
            }],
            remove: vec![],
            parts: vec![],
            count: 1,
        };
        let mut current = vec![entry("a", "hello")];
        assert!(apply_transcript_frame(&mut current, frame).is_err());
    }

    fn tool(id: &str, output: Option<&str>) -> MessagePart {
        MessagePart::Tool {
            id: id.into(),
            call: serde_json::from_value(serde_json::json!({ "kind": "exec", "command": "ls" })).unwrap(),
            is_error: false,
            resolved: output.is_some(),
            output: output.map(Into::into),
            diff: None,
            output_ref: None,
            output_bytes: None,
            diff_ref: None,
            diff_stats: None,
            subagent_ref: None,
            subagent_status: None,
            subagent_tail: None,
            exit_code: None,
            output_truncated: false,
            output_lines: None,
            review: None,
            chats: Vec::new(),
            preview_paths: Vec::new(),
            privacy_suppressed: false,
            execution_key: None,
        }
    }

    fn working(calls: &[MessagePart]) -> SessionMessageEntry {
        let mut e = entry("b", "");
        e.parts = calls.to_vec();
        e.status = Some(crate::parts::MessageStatus::Streaming);
        e
    }

    #[test]
    fn a_reply_s_changed_parts_travel_alone_when_asked_for() {
        let a = entry("a", "prompt");
        let calls: Vec<_> = (0..50).map(|i| tool(&format!("t{i}"), Some("ok"))).collect();
        let b0 = working(&[calls.clone(), vec![tool("t50", None)]].concat());
        let b1 = working(&[calls, vec![tool("t50", Some("done")), tool("t51", None)]].concat());
        let options = DiffOptions { part_patches: true };
        let frame = diff_transcript_with(&[a.clone(), b0.clone()], &[a.clone(), b1.clone()], options);
        match &frame {
            TranscriptFrame::Delta { upsert, parts, .. } => {
                assert!(upsert.is_empty(), "the entry isn't sent whole");
                let at: Vec<_> = parts.iter().map(|p| (p.at, p.part.id().to_owned())).collect();
                assert_eq!(at, vec![(50, "t50".into()), (51, "t51".into())]);
            }
            other => panic!("expected delta, got {other:?}"),
        }
        let json = serde_json::to_value(&frame).unwrap();
        let mut current = vec![a.clone(), b0.clone()];
        apply_transcript_frame(&mut current, serde_json::from_value(json).unwrap()).unwrap();
        assert_eq!(current, vec![a.clone(), b1.clone()]);
        let frame = diff_transcript(&[a.clone(), b0.clone()], &[a.clone(), b1.clone()]);
        let json = serde_json::to_value(&frame).unwrap();
        assert!(json.get("parts").is_none(), "{json}");
        assert_eq!(json["upsert"].as_array().map(Vec::len), Some(1));
        apply(&[a.clone(), b0], &[a, b1]);
    }

    #[test]
    fn other_changes_send_the_entry_whole() {
        let b0 = working(&[tool("t0", None), tool("t1", None)]);
        let mut settled = b0.clone();
        settled.status = Some(crate::parts::MessageStatus::Complete);
        let fewer = working(&[tool("t0", None)]);
        let moved = working(&[tool("t1", None), tool("t0", None)]);
        let options = DiffOptions { part_patches: true };
        for next in [settled, fewer, moved] {
            let frame = diff_transcript_with(std::slice::from_ref(&b0), std::slice::from_ref(&next), options);
            match &frame {
                TranscriptFrame::Delta { upsert, parts, .. } => {
                    assert_eq!(upsert.len(), 1);
                    assert!(parts.is_empty());
                }
                other => panic!("expected delta, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_patch_out_of_place_is_desync() {
        let frame = TranscriptFrame::Delta {
            upsert: vec![],
            append: vec![],
            remove: vec![],
            parts: vec![PartPatch { entry: "b".into(), at: 5, part: tool("t5", None), len: 6 }],
            count: 1,
        };
        let mut current = vec![working(&[tool("t0", None)])];
        assert!(apply_transcript_frame(&mut current, frame).is_err());
    }

    #[test]
    fn large_change_falls_back_to_reset() {
        let prev: Vec<_> = (0..10).map(|i| entry(&format!("p{i}"), "x")).collect();
        let next: Vec<_> = (0..10).map(|i| entry(&format!("n{i}"), "y")).collect();
        assert!(matches!(
            diff_transcript(&prev, &next),
            TranscriptFrame::Reset { .. }
        ));
    }

    #[test]
    fn desync_surfaces_instead_of_corrupting() {
        let frame = TranscriptFrame::Delta {
            upsert: vec![TranscriptUpsert {
                after: Some("missing".into()),
                entry: entry("x", "1"),
            }],
            append: vec![],
            remove: vec![],
            parts: vec![],
            count: 2,
        };
        let mut current = Vec::new();
        assert!(apply_transcript_frame(&mut current, frame).is_err());
    }
}

#[cfg(test)]
mod context_update_tests {
    use super::*;
    #[test]
    fn usage_envelope_is_compatible_with_old_hosts_and_readers() {
        let old = serde_json::json!({"reset": []});
        let update: TranscriptUpdate = serde_json::from_value(old).unwrap();
        assert_eq!(update.context_usage, None);
        assert!(update.replay_baseline.is_none());
        let value = serde_json::to_value(TranscriptUpdate {
            frame: TranscriptFrame::reset::<SessionMessageEntry>(&[]),
            replay_baseline: Some(TranscriptBaseline::default()),
            context_usage: Some(zeronium_proto::ContextUsage {
                tokens: Some(0),
                window: Some(200000),
            }),
        })
        .unwrap();
        assert_eq!(value["contextUsage"]["tokens"], 0);
        let roundtrip: TranscriptUpdate = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            roundtrip.replay_baseline,
            Some(TranscriptBaseline::default())
        );
        assert!(matches!(
            serde_json::from_value::<TranscriptFrame>(value).unwrap(),
            TranscriptFrame::Reset { .. }
        ));
    }

    #[test]
    fn replay_cutoff_keeps_only_historical_parts_and_unicode_text_prefixes() {
        let mut entry = SessionMessageEntry {
            id: "message".into(),
            role: crate::MessageRole::Assistant,
            parts: vec![MessagePart::Text {
                id: "text".into(),
                text: "café".into(),
            }],
            created_at: 0,
            device_id: "host".into(),
            status: Some(crate::MessageStatus::Streaming),
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        };
        let baseline = TranscriptBaseline::capture(&[entry.clone()]);
        assert!(baseline.covers(&entry));
        entry.parts[0] = MessagePart::Text {
            id: "text".into(),
            text: "café recién hecho".into(),
        };
        entry.parts.push(MessagePart::Reasoning {
            id: "new".into(),
            text: "live".into(),
        });
        assert!(!baseline.covers(&entry));
        let historical = baseline.historical_entry(&entry).unwrap();
        assert_eq!(
            historical.parts,
            vec![MessagePart::Text {
                id: "text".into(),
                text: "café".into()
            }]
        );
        entry.parts[0] = MessagePart::Text {
            id: "text".into(),
            text: "🙂🙂".into(),
        };
        assert_eq!(
            baseline.historical_entry(&entry).unwrap().parts[0],
            MessagePart::Text {
                id: "text".into(),
                text: "🙂".into()
            }
        );
    }

    fn window_entries(ids: &[&str]) -> Vec<SessionMessageEntry> {
        ids.iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id": id, "role": "assistant", "createdAt": 1, "deviceId": "d", "parts": [],
                }))
                .unwrap()
            })
            .collect()
    }

    fn slice_ids(
        window: &TranscriptWindow,
        entries: &[SessionMessageEntry],
    ) -> (Vec<String>, usize) {
        let (slice, info) = window.apply(entries);
        assert_eq!(info.total, entries.len());
        (slice.iter().map(|e| e.id.clone()).collect(), info.start)
    }

    #[test]
    fn a_window_counts_from_the_newest_message() {
        let entries = window_entries(&["a", "b", "c", "d"]);
        assert_eq!(
            slice_ids(&TranscriptWindow::tail(1), &entries),
            (vec!["d".to_owned()], 3)
        );
        let paged = TranscriptWindow {
            limit: 2,
            offset: 1,
            after: None,
        };
        assert_eq!(
            slice_ids(&paged, &entries),
            (vec!["b".to_owned(), "c".to_owned()], 1)
        );
        let past = TranscriptWindow {
            limit: 2,
            offset: 9,
            after: None,
        };
        assert_eq!(slice_ids(&past, &entries), (vec![], 0));
        assert_eq!(slice_ids(&TranscriptWindow::tail(9), &entries).0.len(), 4);
    }

    #[test]
    fn replies_start_after_the_message_that_began_the_turn() {
        let entries = window_entries(&["old", "sent", "reply-1", "reply-2"]);
        let after = TranscriptWindow::after("sent", 10);
        assert_eq!(
            slice_ids(&after, &entries),
            (vec!["reply-1".to_owned(), "reply-2".to_owned()], 2)
        );
        assert_eq!(
            slice_ids(&TranscriptWindow::after("sent", 1), &entries).0,
            ["reply-2"]
        );
        assert_eq!(
            slice_ids(&TranscriptWindow::after("later", 10), &entries),
            (vec![], 4)
        );
        assert!(
            slice_ids(&TranscriptWindow::after("reply-2", 10), &entries)
                .0
                .is_empty()
        );
    }

    #[test]
    fn a_window_finds_a_question_older_than_its_slice() {
        let mut entries = window_entries(&["asks", "after"]);
        entries[0].parts.push(MessagePart::Input {
            id: "p".into(),
            request_id: "r1".into(),
            questions: Vec::new(),
            resolved: false,
            answers: None,
        });
        let (slice, info) = TranscriptWindow::tail(1).apply(&entries);
        assert_eq!(slice[0].id, "after");
        assert_eq!(info.pending_input.unwrap().request_id, "r1");
        let MessagePart::Input { resolved, .. } = &mut entries[0].parts[0] else {
            unreachable!()
        };
        *resolved = true;
        assert!(
            TranscriptWindow::tail(1)
                .apply(&entries)
                .1
                .pending_input
                .is_none()
        );
    }

    #[test]
    fn a_reader_takes_the_tail_then_the_rest_and_lands_on_the_transcript() {
        let entry = |id: &str, text: &str| SessionMessageEntry {
            id: id.into(),
            role: crate::schema::MessageRole::Assistant,
            parts: vec![MessagePart::Text { id: "t0".into(), text: text.into() }],
            created_at: 0,
            device_id: "dev".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
            citations: Vec::new(),
        };
        let held: Vec<_> = (0..30).map(|i| entry(&format!("e{i}"), "done")).collect();
        let known: Vec<(String, u64)> = held.iter().map(|e| (e.id.clone(), entry_sum_of(e))).collect();
        let take_tail = |rows: &mut Vec<SessionMessageEntry>, sent: Vec<SessionMessageEntry>| {
            for entry in sent {
                match rows.iter_mut().find(|e| e.id == entry.id) {
                    Some(row) => *row = entry,
                    None => rows.push(entry),
                }
            }
        };
        let check = |first: &[SessionMessageEntry], then: &[SessionMessageEntry], tail: usize| {
            let (sent, holds) = tail_since_known(&known, &first[first.len() - tail..]);
            let mut rows = held.clone();
            take_tail(&mut rows, sent.clone());
            assert_eq!(
                holds,
                rows.iter().map(|e| (e.id.clone(), entry_sum_of(e))).collect::<Vec<_>>(),
                "holds is what the reader holds"
            );
            let frame = delta_from_known(&holds, then);
            let json = serde_json::to_value(&frame).unwrap();
            apply_transcript_frame(&mut rows, serde_json::from_value(json).unwrap()).unwrap();
            assert_eq!(rows, then);
            (sent.into_iter().map(|e| e.id).collect::<Vec<_>>(), frame)
        };
        let mut now = held.clone();
        now[27] = entry("e27", "changed");
        now[5] = entry("e5", "changed");
        now.remove(9);
        now.push(entry("e30", "new"));
        now.push(entry("e31", "new"));
        let (sent, frame) = check(&now, &now, 8);
        assert_eq!(sent, ["e27", "e30", "e31"], "only what changed in the tail");
        let TranscriptFrame::Delta { upsert, remove, .. } = frame else { panic!("a delta") };
        assert_eq!(upsert.iter().map(|u| u.entry.id.as_str()).collect::<Vec<_>>(), ["e5", "e10"]);
        assert_eq!(remove, ["e9"]);
        let (sent, frame) = check(&held, &held, 8);
        assert!(sent.is_empty() && frame.is_empty_delta());
        let mut seam = held.clone();
        seam.insert(29, entry("switch", "seam"));
        let (sent, _) = check(&seam, &seam, 8);
        assert!(sent.is_empty());
        let mut many = held.clone();
        many.extend((30..50).map(|i| entry(&format!("e{i}"), "new")));
        let (sent, _) = check(&many, &many, 8);
        assert_eq!(sent.len(), 8);
        let mut then = now.clone();
        then.retain(|e| e.id != "e31");
        let at = then.iter().position(|e| e.id == "e27").unwrap();
        then[at] = entry("e27", "done");
        check(&now, &then, 8);
        let mut then = now.clone();
        let at = then.iter().position(|e| e.id == "e30").unwrap();
        then[at] = entry("e30", "grew more");
        check(&now, &then, 8);
    }

    #[test]
    fn entry_sum_of_matches_json_value_entry_sum_for_every_part_variant() {
        use crate::parts::{MessageStatus, SubagentStatus, ToolDiffStat};
        use crate::schema::MessageRole;
        use serde_json::json;
        use zeronium_proto::{
            TodoItem, TodoStatus, ToolCall, ToolDiff, ToolReview, ToolReviewStatus,
            UserInputAnswer, UserInputQuestion,
        };

        let assert_exact = |label: &str, entry: &SessionMessageEntry| {
            let expected = entry_sum(&serde_json::to_value(entry).unwrap());
            let actual = entry_sum_of(entry);
            assert_eq!(actual, expected, "FNV-1a mismatch for {label}");
        };

        let all_parts = vec![
            MessagePart::Text {
                id: "t-1".into(),
                text: "hello 世界\nline 2".into(),
            },
            MessagePart::Image {
                id: "img-1".into(),
                path: "/tmp/shot.png".into(),
                name: "shot.png".into(),
                mime_type: "image/png".into(),
            },
            MessagePart::Visual {
                id: "vis-1".into(),
                path: "/tmp/chart.html".into(),
                title: "Latency Chart".into(),
            },
            MessagePart::Reasoning {
                id: "r-1".into(),
                text: "step 1 -> step 2".into(),
            },
            MessagePart::Error {
                id: "err-1".into(),
                message: "timeout after 30s".into(),
            },
            MessagePart::Fork {
                id: "fork-1".into(),
                source_chat_id: "chat-0".into(),
                source_title: "Root Chat".into(),
            },
            MessagePart::Switch {
                id: "sw-1".into(),
                from: "Claude".into(),
                to: "Codex".into(),
                from_harness: None,
                to_harness: None,
            },
            MessagePart::Switch {
                id: "sw-2".into(),
                from: "Claude".into(),
                to: "Codex".into(),
                from_harness: Some("claude-code".into()),
                to_harness: Some("codex".into()),
            },
            MessagePart::Input {
                id: "in-1".into(),
                request_id: "req-1".into(),
                questions: vec![UserInputQuestion {
                    secret: None,
                    id: "q1".into(),
                    header: "Choice".into(),
                    question: "Pick one".into(),
                    options: vec!["Yes".into(), "No".into()],
                    option_descriptions: vec!["Proceed".into(), "Stop".into()],
                    multi_select: false,
                    prefill: Some("Yes".into()),
                    multiline: true,
                    note: Some("optional note".into()),
                }],
                resolved: false,
                answers: None,
            },
            MessagePart::Input {
                id: "in-2".into(),
                request_id: "req-2".into(),
                questions: vec![],
                resolved: true,
                answers: Some(vec![UserInputAnswer {
                    question_id: "q1".into(),
                    labels: vec!["Yes".into(), "Extra".into()],
                }]),
            },
            // Minimal Tool part (all optionals None / default)
            MessagePart::Tool {
                id: "tool-min".into(),
                call: ToolCall::Exec {
                    command: "ls -la".into(),
                },
                is_error: false,
                resolved: false,
                output: None,
                diff: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                diff_stats: None,
                subagent_ref: None,
                subagent_status: None,
                subagent_tail: None,
                preview_paths: Vec::new(),
                exit_code: None,
                output_truncated: false,
                output_lines: None,
                review: None,
                chats: Vec::new(),
                privacy_suppressed: false,
                execution_key: None,
            },
            // Fully populated Tool part (every optional populated)
            MessagePart::Tool {
                id: "tool-max".into(),
                call: ToolCall::Mcp {
                    server: "github".into(),
                    tool: "search".into(),
                    input: Some(json!({
                        "z_key": [true, false, null, -42, 0, 1.5, -0.0, 9007199254740991i64],
                        "a_key": { "nested_b": "val", "nested_a": [] },
                        "m_key": "utf8-✓"
                    })),
                },
                is_error: true,
                resolved: true,
                output: Some("exit status 1\nfailed".into()),
                diff: Some(ToolDiff {
                    path: "src/lib.rs".into(),
                    old_text: Some("old\n".into()),
                    new_text: "new\nline2\n".into(),
                    start_line: Some(12),
                    truncated: true,
                    total_additions: Some(2),
                    total_deletions: Some(1),
                }),
                output_ref: Some("chat/tool-max".into()),
                output_bytes: Some(u64::MAX),
                diff_ref: Some("chat/tool-max.diff".into()),
                diff_stats: Some(vec![ToolDiffStat {
                    path: "src/lib.rs".into(),
                    additions: 2,
                    deletions: 1,
                }]),
                subagent_ref: Some("sub-chat-1".into()),
                subagent_status: Some(SubagentStatus::Running),
                subagent_tail: Some("compiling...".into()),
                preview_paths: vec!["/a.png".into(), "/b.png".into()],
                exit_code: Some(-1),
                output_truncated: true,
                output_lines: Some(500),
                review: Some(ToolReview {
                    status: ToolReviewStatus::Denied,
                    risk: Some("high".into()),
                    reason: Some("unsafe".into()),
                }),
                chats: vec!["c1".into(), "c2".into()],
                privacy_suppressed: true,
                execution_key: Some("exec-key-9".into()),
            },
            // Remaining ToolCall variants & SubagentStatus variants
            MessagePart::Tool {
                id: "tool-todo".into(),
                call: ToolCall::Todo {
                    items: vec![
                        TodoItem::new("first", TodoStatus::Completed),
                        TodoItem::new("second", TodoStatus::InProgress),
                    ],
                },
                is_error: false,
                resolved: true,
                output: None,
                diff: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                diff_stats: None,
                subagent_ref: None,
                subagent_status: Some(SubagentStatus::Done),
                subagent_tail: None,
                preview_paths: Vec::new(),
                exit_code: Some(0),
                output_truncated: false,
                output_lines: None,
                review: None,
                chats: Vec::new(),
                privacy_suppressed: false,
                execution_key: None,
            },
            MessagePart::Tool {
                id: "tool-unknown".into(),
                call: ToolCall::Unknown {
                    name: "custom_tool".into(),
                    input: Some(json!({ "b": 2, "a": 1, "nan_as_null": null })),
                },
                is_error: false,
                resolved: true,
                output: None,
                diff: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                diff_stats: None,
                subagent_ref: None,
                subagent_status: Some(SubagentStatus::Failed),
                subagent_tail: None,
                preview_paths: Vec::new(),
                exit_code: None,
                output_truncated: false,
                output_lines: None,
                review: None,
                chats: Vec::new(),
                privacy_suppressed: false,
                execution_key: None,
            },
        ];

        // Test every part individually and combined, across roles/statuses/optionals/edge ints.
        for (ix, part) in all_parts.iter().enumerate() {
            let e = SessionMessageEntry {
                id: format!("single-{ix}"),
                role: match ix % 3 {
                    0 => MessageRole::User,
                    1 => MessageRole::Assistant,
                    _ => MessageRole::System,
                },
                parts: vec![part.clone()],
                created_at: if ix == 0 { i64::MIN } else if ix == 1 { i64::MAX } else { -(ix as i64) },
                device_id: format!("dev-{ix}"),
                status: match ix % 4 {
                    0 => None,
                    1 => Some(MessageStatus::Streaming),
                    2 => Some(MessageStatus::Complete),
                    _ => Some(MessageStatus::Aborted),
                },
                continuation_of: (ix % 2 == 0).then(|| "root-0".into()),
                duration_ms: (ix % 3 == 0).then_some(12_345),
                citations: Vec::new(),
            };
            assert_exact(&format!("part-{ix}"), &e);
        }

        let combined = SessionMessageEntry {
            id: "combined".into(),
            role: MessageRole::Assistant,
            parts: all_parts,
            created_at: 1_700_000_000_000,
            device_id: "mac".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: Some("root".into()),
            duration_ms: Some(9876),
            citations: Vec::new(),
        };
        assert_exact("combined", &combined);
    }
}
