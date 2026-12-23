pub mod display;
mod markdown;
mod file_icons;
mod rows;
pub(crate) mod style;
mod tools;

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use zeronium_doc::parts::MessagePart;
use zeronium_doc::parts::MessageStatus;
use zeronium_doc::schema::{MessageRole, SessionMessageEntry};
use zeronium_text::WidthCache;

use display::{DisplayBuilder, MathFace, RowDisplay};
use markdown::{Ctx, MathFailures, MathSettings, Px};
pub use rows::{PendingUser, RowKind, TranscriptInput};
use rows::{Gap, Placed, RowBuilder, RowCore, place_row};
pub use style::{FaceRole, StyleDesc};
use style::Typography;

#[uniffi::export(with_foreign)]
pub trait PlatformMeasurer: Send + Sync {
    fn measure(&self, face: FaceRole, size: f32, ligatures: bool, text: String) -> f32;
    fn measure_run(&self, face: FaceRole, size: f32, ligatures: bool, text: String) -> Vec<f32>;
}

struct MeasurerBridge {
    platform: Arc<dyn PlatformMeasurer>,
    styles: Arc<Mutex<HashMap<u16, StyleDesc>>>,
}

impl zeronium_text::FallbackMeasurer for MeasurerBridge {
    fn measure(&self, style: zeronium_text::StyleId, text: &str) -> f32 {
        let Some(desc) = self.styles.lock().unwrap().get(&style.0).cloned() else {
            return 0.0;
        };
        self.platform.measure(desc.face, desc.size, desc.ligatures, text.to_owned())
    }

    fn measure_run(&self, style: zeronium_text::StyleId, text: &str, advances: &mut Vec<f32>) -> bool {
        let Some(desc) = self.styles.lock().unwrap().get(&style.0).cloned() else {
            return false;
        };
        let run = self.platform.measure_run(desc.face, desc.size, desc.ligatures, text.to_owned());
        if run.len() != text.chars().count() {
            return false;
        }
        advances.extend(run);
        true
    }
}

pub(crate) fn typography(text: &TextSystem) -> Typography {
    let styles = Arc::new(Mutex::new(HashMap::new()));
    let fallback = text.measurer.clone().map(|platform| {
        Arc::new(MeasurerBridge {
            platform,
            styles: styles.clone(),
        }) as Arc<dyn zeronium_text::FallbackMeasurer>
    });
    Typography::new(&text.faces, fallback, styles)
}

#[derive(uniffi::Record)]
pub struct FaceData {
    pub role: FaceRole,
    pub bytes: Vec<u8>,
}

#[derive(uniffi::Object)]
pub struct TextSystem {
    faces: Vec<(FaceRole, &'static [u8])>,
    measurer: Option<Arc<dyn PlatformMeasurer>>,
}

#[uniffi::export]
impl TextSystem {
    #[uniffi::constructor]
    pub fn new(faces: Vec<FaceData>, measurer: Option<Arc<dyn PlatformMeasurer>>) -> Arc<Self> {
        Arc::new(Self {
            faces: faces
                .into_iter()
                .map(|f| (f.role, &*Box::leak(f.bytes.into_boxed_slice())))
                .collect(),
            measurer,
        })
    }
}

#[uniffi::export(with_foreign)]
pub trait LayoutListener: Send + Sync {
    fn frame_ready(&self, revision: u64);
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RowPlacement {
    pub index: u32,
    pub key: u64,
    pub version: u64,
    pub y: f32,
    pub height: f32,
    pub kind: RowKind,
}

struct FrameRow {
    core: Arc<RowCore>,
    gap: Gap,
    y: f32,
    height: f32,
    epoch: u64,
    visual: Option<f32>,
}

impl FrameRow {
    fn version(&self) -> u64 {
        self.core.version ^ ((self.gap as u64 + 1) << 58) ^ self.epoch.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }
}

#[derive(uniffi::Object)]
pub struct LayoutFrame {
    revision: u64,
    width: f32,
    scale: f32,
    rows: Vec<FrameRow>,
    total: f32,
    styles: Arc<Vec<StyleDesc>>,
    index: OnceLock<HashMap<u64, u32>>,
    build_micros: u64,
}

#[uniffi::export]
impl LayoutFrame {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn width(&self) -> f32 {
        self.width
    }
    pub fn total_height(&self) -> f32 {
        self.total
    }
    pub fn row_count(&self) -> u32 {
        self.rows.len() as u32
    }
    pub fn build_micros(&self) -> u64 {
        self.build_micros
    }
    pub fn styles(&self) -> Vec<StyleDesc> {
        self.styles.as_ref().clone()
    }
    pub fn style_count(&self) -> u32 {
        self.styles.len() as u32
    }

    pub fn prepared_heap_bytes(&self) -> u64 {
        self.rows.iter().map(|r| rows::content_heap_bytes(&r.core.content) as u64).sum()
    }

    pub fn rows_in(&self, y0: f32, y1: f32) -> Vec<RowPlacement> {
        let start = self.rows.partition_point(|r| r.y + r.height <= y0);
        self.rows[start..]
            .iter()
            .take_while(|r| r.y < y1)
            .enumerate()
            .map(|(i, r)| self.placement_of(start + i, r))
            .collect()
    }

    pub fn placement(&self, index: u32) -> Option<RowPlacement> {
        self.rows.get(index as usize).map(|r| self.placement_of(index as usize, r))
    }

    pub fn all_placements(&self) -> Vec<RowPlacement> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, r)| self.placement_of(i, r))
            .collect()
    }

    pub fn index_of(&self, key: u64) -> Option<u32> {
        if let Some(map) = self.index.get() {
            return map.get(&key).copied();
        }
        // Streaming updates query near the bottom of the transcript; avoid allocating a
        // full HashMap on the main thread when the key sits in the tail or a short list.
        let tail_start = self.rows.len().saturating_sub(64);
        if let Some(rel) = self.rows[tail_start..].iter().rposition(|r| r.core.key == key) {
            return Some((tail_start + rel) as u32);
        }
        if self.rows.len() <= 256 {
            return self.rows[..tail_start]
                .iter()
                .rposition(|r| r.core.key == key)
                .map(|i| i as u32);
        }
        self.index
            .get_or_init(|| self.rows.iter().enumerate().map(|(i, r)| (r.core.key, i as u32)).collect())
            .get(&key)
            .copied()
    }

    pub fn index_at(&self, y: f32) -> Option<u32> {
        if self.rows.is_empty() {
            return None;
        }
        let i = self.rows.partition_point(|r| r.y + r.height <= y);
        Some(i.min(self.rows.len() - 1) as u32)
    }

    pub fn display(&self, index: u32) -> Option<RowDisplay> {
        let r = self.rows.get(index as usize)?;
        let mut out = DisplayBuilder::default();
        let height = place_row(&r.core, r.gap, Px(self.scale), self.width, r.visual, Some(&mut out));
        debug_assert!((height - r.height).abs() < 0.01, "paint/measure divergence");
        Some(RowDisplay {
            key: r.core.key,
            version: r.version(),
            width: self.width,
            height: r.height,
            text: out.text,
            runs: out.runs,
            glyphs: out.glyphs,
            boxes: out.boxes,
            links: out.links,
            scrollers: out.scrollers,
            fades: out.fades,
            widgets: out.widgets,
            copy_text: r.core.copy_text.clone(),
        })
    }

    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        let mut last: Option<&str> = None;
        for r in &self.rows {
            if r.core.copy_text.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str(if last == Some(&*r.core.entry_id) { "\n\n" } else { "\n\n---\n\n" });
            }
            out.push_str(&r.core.copy_text);
            last = Some(&r.core.entry_id);
        }
        out
    }

    pub fn message_text(&self, index: u32) -> Option<String> {
        let entry = &self.rows.get(index as usize)?.core.entry_id;
        let parts: Vec<&str> = self
            .rows
            .iter()
            .filter(|r| &r.core.entry_id == entry && !r.core.copy_text.is_empty())
            .map(|r| r.core.copy_text.as_str())
            .collect();
        Some(parts.join("\n\n"))
    }
}

impl LayoutFrame {
    fn placement_of(&self, index: usize, r: &FrameRow) -> RowPlacement {
        RowPlacement {
            index: index as u32,
            key: r.core.key,
            version: r.version(),
            y: r.y,
            height: r.height,
            kind: r.core.kind,
        }
    }

    fn empty() -> Self {
        Self {
            revision: 0,
            width: 0.0,
            scale: 1.0,
            rows: Vec::new(),
            total: 0.0,
            styles: Arc::new(Vec::new()),
            index: OnceLock::new(),
            build_micros: 0,
        }
    }
}

#[uniffi::export]
pub fn layout_fixture_markdown() -> String {
    FIXTURE.to_owned()
}

const WIDTH_CACHE_BUDGET: usize = 12 << 20;
const WIDTH_CACHE_HARD_BUDGET: usize = 24 << 20;

pub(crate) const FIXTURE: &str = include_str!("fixture.md");

#[uniffi::export]
pub fn debug_line_starts(text_system: Arc<TextSystem>, face: FaceRole, size: f32, width: f32, text: String) -> Vec<u32> {
    let styles = Arc::new(Mutex::new(HashMap::new()));
    let fallback = text_system.measurer.clone().map(|platform| {
        Arc::new(MeasurerBridge { platform, styles: styles.clone() }) as Arc<dyn zeronium_text::FallbackMeasurer>
    });
    let mut typo = Typography::new(&text_system.faces, fallback, styles);
    let (family, weight, italic) = style::decompose(face);
    let style = typo.style(family, weight, italic, size);
    let spans = [zeronium_text::Span::new(0..text.len(), style.id)];
    let p = zeronium_text::prepare(
        &typo.book,
        &mut WidthCache::new(),
        &text,
        if text.is_empty() { &[] } else { &spans },
        &zeronium_text::PrepareOptions {
            white_space: zeronium_text::WhiteSpace::PreWrap,
            overflow_wrap: zeronium_text::OverflowWrap::Anywhere,
            ..Default::default()
        },
    );
    p.lines(width).iter().map(|l| p.utf16_offset(l.range.start) as u32).collect()
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct DebugEntry {
    pub id: String,
    pub user: bool,
    pub text: String,
    pub streaming: bool,
}

enum Msg {
    Input(TranscriptInput),
    Viewport { width: f32, scale: f32 },
    Math(MathSettings),
    Toggle(u64),
    ToggleDetail { row: u64, detail: u64, open: bool },
    Visual(Option<u64>),
    Shutdown,
}

struct Shared {
    frame: Mutex<Arc<LayoutFrame>>,
}

#[derive(uniffi::Object)]
pub struct TranscriptView {
    tx: Mutex<Sender<Msg>>,
    shared: Arc<Shared>,
    watch: Mutex<Option<zeronium_client::SnapshotWatch>>,
    subagent: Mutex<Option<crate::client_ffi::companions::SubagentFollow>>,
    followed: Mutex<Option<(Arc<crate::client_ffi::CoreClient>, zeronium_client::SessionHandle)>>,
    visuals: Arc<crate::visual::VisualHub>,
}

fn session_input(snap: &zeronium_client::SessionSnapshot, client: &crate::client_ffi::CoreClient) -> TranscriptInput {
    TranscriptInput {
        entries: snap.transcript_messages(),
        pending: snap
            .pending
            .iter()
            .map(|p| PendingUser {
                id: p.message_id.clone(),
                text: p.text.clone(),
            })
            .collect(),
        working: snap.working,
        working_since_ms: snap.working_since_ms,
        streaming: snap.streaming,
        workspace: Some(client.client().workspace()),
    }
}

struct SubagentInput(Mutex<Sender<Msg>>);

impl zeronium_client::SubagentSink for SubagentInput {
    fn transcript(&self, entries: Vec<Arc<SessionMessageEntry>>) {
        let live = entries.last().is_some_and(|e| e.status == Some(MessageStatus::Streaming));
        let input = TranscriptInput {
            entries,
            pending: Vec::new(),
            working: live,
            working_since_ms: None,
            streaming: live,
            workspace: None,
        };
        let _ = self.0.lock().unwrap().send(Msg::Input(input));
    }

    fn unavailable(&self, _message: String) {}
}

#[uniffi::export]
impl TranscriptView {
    #[uniffi::constructor]
    pub fn new(text: Arc<TextSystem>, listener: Arc<dyn LayoutListener>) -> Arc<Self> {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            frame: Mutex::new(Arc::new(LayoutFrame::empty())),
        });
        let remeasure = Mutex::new(tx.clone());
        let visuals = Arc::new(crate::visual::VisualHub::new(
            text.clone(),
            Arc::new(move |key| {
                let _ = remeasure.lock().unwrap().send(Msg::Visual(Some(key)));
            }),
        ));
        let worker_shared = shared.clone();
        let worker_visuals = visuals.clone();
        thread::Builder::new()
            .name("zeronium-layout".into())
            .stack_size(8 << 20)
            .spawn(move || Worker::new(&text, worker_shared, listener, Some(worker_visuals)).run(rx))
            .expect("spawn layout thread");
        Arc::new(Self {
            tx: Mutex::new(tx),
            shared,
            watch: Mutex::new(None),
            subagent: Mutex::new(None),
            followed: Mutex::new(None),
            visuals,
        })
    }

    pub fn set_visual_source(&self, client: Arc<crate::client_ffi::CoreClient>, device_id: String, pixel_scale: f32) {
        if device_id.is_empty() {
            return;
        }
        self.visuals.set_source(client.client().clone(), device_id, pixel_scale);
        self.send(Msg::Visual(None));
    }

    pub fn visual(&self, id: String) -> Option<Arc<crate::visual::VisualSession>> {
        self.visuals.session(&id)
    }

    pub fn attach(&self, client: Arc<crate::client_ffi::CoreClient>, chat_id: String) -> bool {
        let Some(handle) = client.session_handle(&chat_id) else {
            return false;
        };
        let tx = Mutex::new(self.tx.lock().unwrap().clone());
        let workspace = client.clone();
        let guard = handle.watch(move |snap| {
            let _ = tx.lock().unwrap().send(Msg::Input(session_input(&snap, &workspace)));
        });
        *self.watch.lock().unwrap() = Some(guard);
        *self.followed.lock().unwrap() = Some((client, handle));
        true
    }

    pub fn workspace_changed(&self) {
        let Some((client, handle)) = self.followed.lock().unwrap().clone() else {
            return;
        };
        self.send(Msg::Input(session_input(&handle.snapshot(), &client)));
    }

    pub fn attach_subagent(
        &self,
        client: Arc<crate::client_ffi::CoreClient>,
        chat_id: String,
        doc_id: String,
        frozen: bool,
    ) -> bool {
        let sink = Arc::new(SubagentInput(Mutex::new(self.tx.lock().unwrap().clone())));
        let follow = crate::client_ffi::companions::follow_subagent(&client, &chat_id, &doc_id, frozen, sink);
        let attached = follow.is_some();
        *self.subagent.lock().unwrap() = follow;
        attached
    }

    pub fn set_viewport(&self, width: f32, text_scale: f32) {
        self.send(Msg::Viewport {
            width,
            scale: text_scale,
        });
    }

    pub fn set_math(&self, enabled: bool, face: MathFace, size_percent: u16) {
        self.send(Msg::Math(MathSettings::new(enabled, face.into(), size_percent)));
    }

    pub fn toggle(&self, key: u64) {
        self.send(Msg::Toggle(key));
    }

    pub fn toggle_detail(&self, row: u64, detail: u64, open: bool) {
        self.send(Msg::ToggleDetail { row, detail, open });
    }

    pub fn frame(&self) -> Arc<LayoutFrame> {
        self.shared.frame.lock().unwrap().clone()
    }

    pub fn set_debug_entries(&self, entries: Vec<DebugEntry>, working: bool) {
        self.send(Msg::Input(debug_input(entries, working)));
    }

    pub fn close(&self) {
        self.watch.lock().unwrap().take();
        self.followed.lock().unwrap().take();
        self.subagent.lock().unwrap().take();
        self.visuals.shutdown();
        self.send(Msg::Shutdown);
    }
}

impl TranscriptView {
    pub fn set_input(&self, input: TranscriptInput) {
        self.send(Msg::Input(input));
    }

    fn send(&self, msg: Msg) {
        let _ = self.tx.lock().unwrap().send(msg);
    }
}

impl Drop for TranscriptView {
    fn drop(&mut self) {
        self.visuals.shutdown();
        self.send(Msg::Shutdown);
    }
}

pub(crate) fn debug_input(entries: Vec<DebugEntry>, working: bool) -> TranscriptInput {
    TranscriptInput {
        entries: entries
            .into_iter()
            .map(|e| {
                Arc::new(SessionMessageEntry {
                    parts: vec![MessagePart::Text {
                        id: "t0".into(),
                        text: e.text,
                    }],
                    id: e.id,
                    role: if e.user { MessageRole::User } else { MessageRole::Assistant },
                    created_at: 0,
                    device_id: String::new(),
                    status: Some(if e.streaming { MessageStatus::Streaming } else { MessageStatus::Complete }),
                    continuation_of: None,
                    duration_ms: None,
                    citations: Vec::new(),
                })
            })
            .collect(),
        pending: Vec::new(),
        working,
        working_since_ms: None,
        streaming: working,
        workspace: None,
    }
}

struct HeightMemo {
    core: Arc<RowCore>,
    gap: Gap,
    width: f32,
    height: f32,
    /// The pass that last placed this row; rows a pass didn't see go.
    seen: u64,
}

/// The shortest gap between layout passes while a reply streams: about 12
/// passes a second, 5 when the phone is saving energy — the rate Swift
/// applies frames at (`FrameRelay`), so no pass is laid out only to be
/// dropped. Every pass costs a frame on both sides.
pub(crate) fn stream_interval() -> std::time::Duration {
    zeronium_client::energy::pick(std::time::Duration::from_millis(80), std::time::Duration::from_millis(200))
}

/// Whether a pass produced exactly the frame Swift already has: the same
/// rows (by identity), gaps, positions, heights and visual epochs.
fn same_rows(old: &LayoutFrame, rows: &[FrameRow], width: f32, scale: f32, total: f32) -> bool {
    old.revision != 0
        && old.width == width
        && old.scale == scale
        && old.total == total
        && old.rows.len() == rows.len()
        && old.rows.iter().zip(rows).all(|(a, b)| {
            Arc::ptr_eq(&a.core, &b.core)
                && a.gap == b.gap
                && a.y == b.y
                && a.height == b.height
                && a.epoch == b.epoch
                && a.visual == b.visual
        })
}

pub(crate) struct Worker {
    typo: Typography,
    cache: WidthCache,
    builder: RowBuilder,
    heights: HashMap<u64, HeightMemo>,
    input: TranscriptInput,
    width: f32,
    math: MathSettings,
    math_failures: MathFailures,
    revision: u64,
    pass_seq: u64,
    styles: Arc<Vec<StyleDesc>>,
    shared: Arc<Shared>,
    listener: Option<Arc<dyn LayoutListener>>,
    visuals: Option<Arc<crate::visual::VisualHub>>,
}

impl Worker {
    fn new(
        text: &TextSystem,
        shared: Arc<Shared>,
        listener: Arc<dyn LayoutListener>,
        visuals: Option<Arc<crate::visual::VisualHub>>,
    ) -> Self {
        Self {
            typo: typography(text),
            cache: WidthCache::new(),
            builder: RowBuilder::default(),
            heights: HashMap::new(),
            input: TranscriptInput::default(),
            width: 0.0,
            math: MathSettings::default(),
            math_failures: MathFailures::default(),
            revision: 0,
            pass_seq: 0,
            styles: Arc::new(Vec::new()),
            shared,
            listener: Some(listener),
            visuals,
        }
    }

    /// Drains messages and lays out. While a reply streams, passes are paced
    /// to [`stream_interval`]: the first change after a quiet spell lays out
    /// at once, later ones coalesce until the interval is up, and a deferred
    /// change always lands when it ends (so the final text is never lost).
    /// What a person does (resize, toggles, math settings) never waits.
    fn run(mut self, rx: Receiver<Msg>) {
        let mut pending = false;
        let mut last_pass: Option<Instant> = None;
        loop {
            let first = if pending {
                let wait = last_pass.map_or(std::time::Duration::ZERO, |at| stream_interval().saturating_sub(at.elapsed()));
                match rx.recv_timeout(wait) {
                    Ok(msg) => Some(msg),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => return,
                }
            };
            let mut dirty = pending;
            let mut urgent = false;
            for msg in first.into_iter().chain(rx.try_iter()) {
                match msg {
                    Msg::Shutdown => return,
                    Msg::Input(input) => {
                        self.input = input;
                        dirty = true;
                    }
                    Msg::Viewport { width, scale } => {
                        if (scale - self.typo.scale).abs() > f32::EPSILON {
                            self.typo.scale = scale;
                            self.rebuild();
                            self.cache = WidthCache::new();
                        }
                        self.width = width;
                        dirty = true;
                        urgent = true;
                    }
                    Msg::Math(math) => {
                        let changed = self.set_math(math);
                        dirty |= changed;
                        urgent |= changed;
                    }
                    Msg::ToggleDetail { row, detail, open } => {
                        self.builder.detail_open.insert(detail, !open);
                        self.builder.invalidate(row);
                        dirty = true;
                        urgent = true;
                    }
                    Msg::Visual(key) => {
                        if let Some(key) = key {
                            self.heights.remove(&key);
                        }
                        dirty = true;
                    }
                    Msg::Toggle(key) => {
                        if !self.builder.expanded.remove(&key) && !self.builder.collapsed.remove(&key) {
                            if self.is_open(key) {
                                self.builder.collapsed.insert(key);
                            } else {
                                self.builder.expanded.insert(key);
                            }
                        }
                        self.builder.invalidate(key);
                        dirty = true;
                        urgent = true;
                    }
                }
            }
            if !dirty {
                continue;
            }
            if !(self.width > 0.0 && self.typo.has_faces()) {
                pending = false;
                continue;
            }
            let live = self.input.streaming || self.input.working;
            let due = urgent || !live || last_pass.is_none_or(|at| at.elapsed() >= stream_interval());
            if !due {
                pending = true;
                continue;
            }
            pending = false;
            last_pass = Some(Instant::now());
            self.pass();
            let bytes = self.cache.stats().bytes;
            if bytes > WIDTH_CACHE_HARD_BUDGET || (!live && bytes > WIDTH_CACHE_BUDGET) {
                self.cache = WidthCache::new();
            }
        }
    }

    fn set_math(&mut self, math: MathSettings) -> bool {
        if math == self.math {
            return false;
        }
        self.math = math;
        self.rebuild();
        true
    }

    fn rebuild(&mut self) {
        let old = std::mem::take(&mut self.builder);
        self.builder.expanded = old.expanded;
        self.builder.collapsed = old.collapsed;
        self.builder.detail_open = old.detail_open;
        self.builder.visual_slots = old.visual_slots;
        self.heights.clear();
    }

    fn is_open(&self, key: u64) -> bool {
        let frame = self.shared.frame.lock().unwrap().clone();
        frame
            .index_of(key)
            .and_then(|i| frame.rows.get(i as usize))
            .is_some_and(|r| match &r.core.content {
                rows::Content::Tools(t) => t.expanded,
                rows::Content::User(u) => u.expanded,
                _ => false,
            })
    }

    pub(crate) fn pass(&mut self) -> Arc<LayoutFrame> {
        let started = Instant::now();
        let placed: Vec<Placed> = {
            let mut ctx = Ctx {
                typo: &mut self.typo,
                cache: &mut self.cache,
                math: self.math,
                math_failures: &mut self.math_failures,
                in_table: false,
                math_area: 0.0,
                plain_code: false,
                citations: Vec::new(),
            };
            self.builder.build(&mut ctx, &self.input)
        };
        let px = Px(self.typo.scale);
        let mut rows = Vec::with_capacity(placed.len());
        let mut y = 0.0f32;
        self.pass_seq = self.pass_seq.wrapping_add(1);
        let seq = self.pass_seq;
        for p in placed {
            let (epoch, visual) = match &p.core.content {
                rows::Content::Visual(slot) => {
                    if let Some(visuals) = &self.visuals {
                        visuals.ensure(slot, p.core.key, rows::column_width(px, self.width), self.typo.scale);
                    }
                    slot.snapshot()
                }
                _ => (0, None),
            };
            let height = match self.heights.get_mut(&p.core.key) {
                Some(m)
                    if Arc::ptr_eq(&m.core, &p.core) && m.gap == p.gap && m.width == self.width && visual.is_none() =>
                {
                    m.seen = seq;
                    m.height
                }
                _ => {
                    let height = place_row(&p.core, p.gap, px, self.width, visual, None);
                    self.heights.insert(
                        p.core.key,
                        HeightMemo {
                            core: p.core.clone(),
                            gap: p.gap,
                            width: self.width,
                            height,
                            seen: seq,
                        },
                    );
                    height
                }
            };
            rows.push(FrameRow {
                core: p.core,
                gap: p.gap,
                y,
                height,
                epoch,
                visual,
            });
            y += height;
        }
        if self.heights.len() > rows.len() {
            self.heights.retain(|_, m| m.seen == seq);
        }
        let total = y + px.v(16.0);
        {
            let old = self.shared.frame.lock().unwrap().clone();
            if same_rows(&old, &rows, self.width, self.typo.scale, total) {
                return old;
            }
        }
        if self.styles.len() != self.typo.table().len() {
            self.styles = Arc::new(self.typo.table().to_vec());
        }
        self.revision += 1;
        let frame = Arc::new(LayoutFrame {
            revision: self.revision,
            width: self.width,
            scale: self.typo.scale,
            rows,
            total,
            styles: self.styles.clone(),
            index: OnceLock::new(),
            build_micros: started.elapsed().as_micros() as u64,
        });
        *self.shared.frame.lock().unwrap() = frame.clone();
        if let Some(l) = &self.listener {
            l.frame_ready(self.revision);
        }
        frame
    }
}

#[cfg(test)]
pub(crate) mod tests;
