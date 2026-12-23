use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use zgx::input::{InputEvent, PointerButton};
use zgx::scene::{NodeId, NodeKind, Rect, Scene};
use zgx_gpu::GpuRenderer;
use zgx_script::{ScriptHost, testing::TestApp};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/citations_fixture.luau")
}

fn mount_fixture(w: f32, h: f32, dark: bool) -> (TestApp, GpuRenderer) {
    let script = fixture_path();
    let app = TestApp::try_new(|runtime| {
        let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, script.clone()), &script);
        host.action("appearance", |_| {});
        host.action("close", |_| {});
        host.shared("audit.dark", dark);
        host.shared("zgx.window.size", zgx_script::window_size_value(w, h));
        host
    })
    .expect("mount citations_fixture");
    crate::citations::install(&app.host, app.ui.downgrade());
    app.ui.scene.borrow_mut().resize(w, h);
    let scale = 2.0f32;
    let mut gpu = GpuRenderer::new((w * scale).round() as u32, (h * scale).round() as u32)
        .expect("init GpuRenderer");
    gpu.set_scale_factor(scale);
    for font in crate::fonts() {
        font.expect("font").install(&mut gpu.text_system().borrow_mut());
    }
    gpu.install_text(&mut app.ui.scene.borrow_mut());
    app.ui.refresh_text_geometry();
    app.frames(12);
    (app, gpu)
}

/// Locate the exact window-space center `(x, y)` of a substring inside any
/// `RichText` node in the scene using the real text shaper.
fn find_anchor_center(scene: &Scene, needle: &str) -> Option<(f32, f32, Rect)> {
    let mut stack = vec![scene.root()];
    while let Some(id) = stack.pop() {
        if let NodeKind::RichText { text } = scene.kind(id) {
            let full = text.text();
            if let Some(start) = full.find(needle) {
                let finish = start + needle.len();
                let b = scene.bounds(id);
                if b.width > 0.0 && b.height > 0.0 {
                    let shaped = scene.shape_rich_text(text, Some(b.width));
                    let rects = shaped.selection(start..finish);
                    if let Some(r) = rects.first() {
                        let win_rect = Rect {
                            x: b.x + r.x,
                            y: b.y + r.y,
                            width: r.width,
                            height: r.height,
                        };
                        return Some((
                            win_rect.x + win_rect.width * 0.5,
                            win_rect.y + win_rect.height * 0.5,
                            win_rect,
                        ));
                    }
                }
            }
        }
        for &child in scene.children(id).iter().rev() {
            stack.push(child);
        }
    }
    None
}

fn pointer_move(app: &mut TestApp, x: f32, y: f32) {
    app.ui.dispatch(InputEvent::PointerMove { x, y });
    app.settle();
}

fn pointer_click(app: &mut TestApp, x: f32, y: f32) {
    let button = PointerButton::Primary;
    app.ui.dispatch(InputEvent::PointerDown { x, y, button });
    app.ui.dispatch(InputEvent::PointerUp { x, y, button });
    app.settle();
}

fn collect_all_texts(scene: &Scene, id: NodeId, out: &mut Vec<String>) {
    match scene.kind(id) {
        NodeKind::Text { text, .. } if !text.is_empty() => out.push(text.to_string()),
        NodeKind::RichText { text } if !text.text().is_empty() => out.push(text.text().to_owned()),
        _ => {}
    }
    for &c in scene.children(id) {
        collect_all_texts(scene, c, out);
    }
}

fn card_texts(app: &mut TestApp) -> Vec<String> {
    let Some(node) = app.find("citation-evidence-card") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_all_texts(&app.ui.scene.borrow(), node, &mut out);
    out
}

#[test]
fn citations_hover_and_switch_smoothly() {
    let (mut app, _gpu) = mount_fixture(780.0, 520.0, true);
    assert!(app.error().is_none(), "fixture error: {:?}", app.error());

    let (rx, ry, r_rect) = find_anchor_center(&app.ui.scene.borrow(), "retry.ts")
        .expect("find retry.ts anchor");
    let (bx, by, b_rect) = find_anchor_center(&app.ui.scene.borrow(), "18ms")
        .expect("find 18ms anchor");
    let (sx, sy, s_rect) = find_anchor_center(&app.ui.scene.borrow(), "100 req/s")
        .expect("find 100 req/s anchor");
    let (mx, my, m_rect) = find_anchor_center(&app.ui.scene.borrow(), "30-day written notice")
        .expect("find 30-day written notice anchor");
    let p2_bounds = app.bounds("citations-prose-2");
    let p3_bounds = app.bounds("citations-prose-3");

    // 1. Hover retry.ts -> Edit diff card directly underneath retry.ts, floating OVER paragraph 2,
    //    highlighting ONLY the hovered quote (not the whole sentence)
    pointer_move(&mut app, rx, ry);
    app.frames(18);
    let wash_bounds = app.bounds(".citation-quote-wash");
    assert!(
        (wash_bounds.width - (r_rect.width + 8.0)).abs() < 4.0,
        "highlight wash should match only the hovered quote ({:.1}px), got {:.1}px",
        r_rect.width + 8.0,
        wash_bounds.width
    );
    let card_bounds = app.bounds("citation-evidence-card");
    let expected_top = r_rect.y + r_rect.height + 8.0;
    assert!(
        (card_bounds.y - expected_top).abs() < 6.0,
        "card should appear directly under retry.ts (~{expected_top:.1}), got {:.1}",
        card_bounds.y
    );
    assert!(
        card_bounds.y < p2_bounds.y + p2_bounds.height && card_bounds.y + card_bounds.height > p2_bounds.y,
        "card should float over paragraph 2 below it (card={card_bounds:?}, p2={p2_bounds:?})"
    );
    let texts = card_texts(&mut app);
    assert!(
        texts.iter().any(|t| t.contains("Edited retry.ts")),
        "expected Edited retry.ts in card, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "+3") && texts.iter().any(|t| t == "-2"),
        "expected +3/-2 stats in card, got {texts:?}"
    );

    // Move away -> card closes cleanly, revealing lower paragraphs
    pointer_move(&mut app, 12.0, 12.0);
    app.frames(25);
    assert!(
        !app.shown("citation-evidence-card"),
        "card must close after user stops hovering retry.ts"
    );

    // 2. Hover 18ms in paragraph 2 -> Exec benchmark card directly underneath 18ms, floating OVER paragraph 3
    pointer_move(&mut app, bx, by);
    app.frames(18);
    let card_bounds = app.bounds("citation-evidence-card");
    let expected_top = b_rect.y + b_rect.height + 8.0;
    assert!(
        (card_bounds.y - expected_top).abs() < 6.0,
        "card should appear directly under 18ms (~{expected_top:.1}), got {:.1}",
        card_bounds.y
    );
    assert!(
        card_bounds.y < p3_bounds.y + p3_bounds.height && card_bounds.y + card_bounds.height > p3_bounds.y,
        "card should float over paragraph 3 below it (card={card_bounds:?}, p3={p3_bounds:?})"
    );
    let texts = card_texts(&mut app);
    assert!(
        texts.iter().any(|t| t.contains("node scripts/bench.mjs --load")),
        "expected bench command in card, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("Benchmark load latency")),
        "expected Benchmark load latency footer, got {texts:?}"
    );

    // Move away -> closes
    pointer_move(&mut app, 12.0, 12.0);
    app.frames(25);
    assert!(!app.shown("citation-evidence-card"));

    // 3. Hover 100 req/s in paragraph 3 -> Website quote card right under 100 req/s
    pointer_move(&mut app, sx, sy);
    app.frames(18);
    let card_bounds = app.bounds("citation-evidence-card");
    let expected_top = s_rect.y + s_rect.height + 8.0;
    assert!(
        (card_bounds.y - expected_top).abs() < 6.0,
        "card should appear directly under 100 req/s (~{expected_top:.1}), got {:.1} (card={card_bounds:?}, s_rect={s_rect:?})",
        card_bounds.y
    );
    let texts = card_texts(&mut app);
    assert!(
        texts.iter().any(|t| t.contains("docs.stripe.com")),
        "expected docs.stripe.com footer, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("100 read operations per second")),
        "expected Stripe quote body, got {texts:?}"
    );

    // 4. Glide across to 30-day written notice -> large 12-line PDF excerpt sits strictly
    //    BELOW the hovered quote (never overlapping it!), stays height-capped and inside viewport
    pointer_move(&mut app, mx, my);
    app.frames(18);
    let card_bounds = app.bounds("citation-evidence-card");
    let expected_top = m_rect.y + m_rect.height + 8.0;
    assert!(
        (card_bounds.y - expected_top).abs() < 6.0,
        "large PDF card should appear directly under 30-day written notice (~{expected_top:.1}), got {:.1}",
        card_bounds.y
    );
    assert!(
        card_bounds.y >= m_rect.y + m_rect.height,
        "card must never overlap the hovered quote (card.y={:.1}, quote_bottom={:.1})",
        card_bounds.y,
        m_rect.y + m_rect.height
    );
    assert!(
        card_bounds.height <= 310.0,
        "large document excerpt must be height-capped and scrollable, got {:.1}px",
        card_bounds.height
    );
    assert!(
        card_bounds.y + card_bounds.height <= 520.0,
        "card must stay inside viewport, got bottom {:.1}",
        card_bounds.y + card_bounds.height
    );
    let texts = card_texts(&mut app);
    assert!(
        texts.iter().any(|t| t.contains("Read msa-2026.pdf")),
        "expected Read msa-2026.pdf footer, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("p. 12")),
        "expected p. 12 meta, got {texts:?}"
    );

    // Moving cursor down into the card keeps it open (so the user can read/scroll big text),
    // and leaving the card dismisses it cleanly.
    pointer_move(
        &mut app,
        card_bounds.x + card_bounds.width * 0.5,
        card_bounds.y + card_bounds.height * 0.5,
    );
    app.frames(25);
    assert!(
        app.shown("citation-evidence-card"),
        "card should remain open while pointer is inside it"
    );

    // 5. Move away -> closes cleanly
    pointer_move(&mut app, 12.0, 12.0);
    app.frames(25);
    assert!(
        !app.shown("citation-evidence-card"),
        "expected card to dismiss after leaving card"
    );

    // 6. Click 18ms -> expands Activity group
    pointer_move(&mut app, bx, by);
    app.frames(4);
    pointer_click(&mut app, bx, by);
    app.frames(10);
    assert!(app.error().is_none(), "script error after interaction: {:?}", app.error());
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Draw a crisp macOS-style vector pointer cursor with dark fill, white outline,
/// and subtle shadow onto an RGBA8 buffer at logical coordinate `(cx, cy)`.
fn draw_cursor(rgba: &mut [u8], pw: u32, ph: u32, scale: f32, cx: f32, cy: f32) {
    // Classic crisp arrow polygon in logical points (tip at 0,0)
    const POLY: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 17.5),
        (4.2, 13.6),
        (7.1, 19.6),
        (9.5, 18.5),
        (6.6, 12.6),
        (12.2, 12.6),
    ];

    fn point_in_poly(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
        let mut inside = false;
        let mut j = poly.len() - 1;
        for i in 0..poly.len() {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
        inside
    }

    fn dist_to_seg(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
        let vx = b.0 - a.0;
        let vy = b.1 - a.1;
        let wx = px - a.0;
        let wy = py - a.1;
        let len2 = vx * vx + vy * vy;
        let t = if len2 > 0.0 { ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let dx = px - (a.0 + t * vx);
        let dy = py - (a.1 + t * vy);
        (dx * dx + dy * dy).sqrt()
    }

    fn dist_to_poly(px: f32, py: f32, poly: &[(f32, f32)]) -> f32 {
        let mut best = f32::MAX;
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            best = best.min(dist_to_seg(px, py, a, b));
        }
        best
    }

    fn blend(dst: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
        let a = a.clamp(0.0, 1.0);
        if a <= 0.001 {
            return;
        }
        dst[0] = (r * a + dst[0] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        dst[1] = (g * a + dst[1] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        dst[2] = (b * a + dst[2] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        dst[3] = 255;
    }

    let min_x = ((cx - 4.0) * scale).floor().max(0.0) as u32;
    let max_x = ((cx + 18.0) * scale).ceil().min(pw as f32) as u32;
    let min_y = ((cy - 4.0) * scale).floor().max(0.0) as u32;
    let max_y = ((cy + 25.0) * scale).ceil().min(ph as f32) as u32;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let lx = (x as f32 + 0.5) / scale - cx;
            let ly = (y as f32 + 0.5) / scale - cy;
            let idx = ((y * pw + x) * 4) as usize;

            // Subtle drop shadow offset (0.8, 1.6)
            let sx = lx - 0.8;
            let sy = ly - 1.6;
            let s_in = point_in_poly(sx, sy, &POLY);
            let s_d = if s_in { 0.0 } else { dist_to_poly(sx, sy, &POLY) };
            if s_d < 3.2 {
                let sa = (1.0 - s_d / 3.2).powi(2) * 0.34;
                blend(&mut rgba[idx..idx + 4], 0.0, 0.0, 0.0, sa);
            }

            let inside = point_in_poly(lx, ly, &POLY);
            let edge = dist_to_poly(lx, ly, &POLY);
            let sd = if inside { -edge } else { edge };
            // White outer stroke up to +1.35pt, crisp anti-aliasing over 0.5pt
            if sd < 1.85 {
                let outer_a = ((1.35 - sd) / 0.5).clamp(0.0, 1.0);
                if outer_a > 0.0 {
                    blend(&mut rgba[idx..idx + 4], 255.0, 255.0, 255.0, outer_a);
                }
                let inner_a = ((-0.15 - sd) / 0.45).clamp(0.0, 1.0);
                if inner_a > 0.0 {
                    blend(&mut rgba[idx..idx + 4], 18.0, 18.0, 22.0, inner_a);
                }
            }
        }
    }
}

fn save_png(path: &PathBuf, rgba: &[u8], w: u32, h: u32) {
    let file = std::fs::File::create(path).expect("create keyframe png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}

#[test]
#[ignore = "run on purpose: renders smooth 60fps MP4 + animated GIF demo video"]
fn record_citations_demo_video() {
    let out_dir = PathBuf::from(
        std::env::var("CITATIONS_VIDEO_OUT").unwrap_or_else(|_| "/tmp/zeronium-citations-demo".into()),
    );
    std::fs::create_dir_all(&out_dir).expect("mkdir out_dir");

    let ffmpeg = std::env::var("FFMPEG_BIN").unwrap_or_else(|_| "ffmpeg".into());
    let (w, h, scale) = (780.0f32, 520.0f32, 2.0f32);
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    let (mut app, mut gpu) = mount_fixture(w, h, true);
    assert!(app.error().is_none(), "fixture error: {:?}", app.error());

    let p_retry = find_anchor_center(&app.ui.scene.borrow(), "retry.ts").expect("retry.ts");
    let p_queue = find_anchor_center(&app.ui.scene.borrow(), "queue.ts").expect("queue.ts");
    let p_bench = find_anchor_center(&app.ui.scene.borrow(), "18ms").expect("18ms");
    let p_stripe = find_anchor_center(&app.ui.scene.borrow(), "100 req/s").expect("100 req/s");
    let p_msa = find_anchor_center(&app.ui.scene.borrow(), "30-day written notice").expect("30-day written notice");

    let start_pos = (48.0f32, 34.0f32);
    let clear_right = (728.0f32, p_queue.1 - 12.0);
    let clear_mid = (728.0f32, p_bench.1 - 10.0);
    let end_pos = start_pos;

    // Choreography at 60 fps showing:
    // - Card floats directly under hovered quote, OVER lower paragraphs
    // - Smooth horizontal glide between quotes on the same line
    // - Leaving closes the card to reveal content below
    // - Big 12-line PDF quote caps height cleanly inside scrollable container
    let segments: Vec<((f32, f32), (f32, f32), usize, Option<&str>)> = vec![
        (start_pos, start_pos, 24, Some("frame-01-rest")),
        // Hover retry.ts (card pops directly under retry.ts, OVER paragraph 2)
        (start_pos, (p_retry.0, p_retry.1), 28, None),
        ((p_retry.0, p_retry.1), (p_retry.0, p_retry.1), 96, Some("frame-02-retry")),
        // Glide horizontally to queue.ts -> card glides right to sit under queue.ts
        ((p_retry.0, p_retry.1), (p_queue.0, p_queue.1), 30, None),
        ((p_queue.0, p_queue.1), (p_queue.0, p_queue.1), 72, Some("frame-03-queue")),
        // Move off quote -> card closes, revealing paragraphs below
        ((p_queue.0, p_queue.1), clear_right, 22, None),
        (clear_right, clear_right, 22, None),
        // Hover 18ms in paragraph 2 -> card pops right under 18ms, OVER paragraph 3
        (clear_right, (p_bench.0, p_bench.1), 28, None),
        ((p_bench.0, p_bench.1), (p_bench.0, p_bench.1), 96, Some("frame-04-bench")),
        // Move off -> closes cleanly
        ((p_bench.0, p_bench.1), clear_mid, 22, None),
        (clear_mid, clear_mid, 22, None),
        // Hover 100 req/s in paragraph 3 -> Website quote card right under 100 req/s
        (clear_mid, (p_stripe.0, p_stripe.1), 28, None),
        ((p_stripe.0, p_stripe.1), (p_stripe.0, p_stripe.1), 96, Some("frame-05-stripe")),
        // Glide right to 30-day written notice -> large scrollable PDF excerpt directly below
        ((p_stripe.0, p_stripe.1), (p_msa.0, p_msa.1), 30, None),
        ((p_msa.0, p_msa.1), (p_msa.0, p_msa.1), 102, Some("frame-06-msa")),
        // Move off -> fades out cleanly
        ((p_msa.0, p_msa.1), end_pos, 24, None),
        (end_pos, end_pos, 32, Some("frame-07-dismissed")),
    ];

    let mp4_path = out_dir.join("citations-demo.mp4");
    let mut child = Command::new(&ffmpeg)
        .args([
            "-y",
            "-f", "rawvideo",
            "-pixel_format", "rgba",
            "-video_size", &format!("{pw}x{ph}"),
            "-framerate", "60",
            "-i", "pipe:0",
            "-c:v", "libx264",
            "-pix_fmt", "yuv420p",
            "-crf", "16",
            "-preset", "medium",
            "-movflags", "+faststart",
            mp4_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn ffmpeg for mp4");

    let mut stdin = child.stdin.take().expect("ffmpeg stdin");
    let all = [Rect { x: 0.0, y: 0.0, width: w, height: h }];
    let backdrop = [0x14u8, 0x14u8, 0x16u8];

    let mut total_frames = 0usize;
    for (from, to, count, keyframe) in segments {
        for i in 0..count {
            let t = if count <= 1 { 1.0 } else { ease_in_out_cubic(i as f32 / (count - 1) as f32) };
            let cx = from.0 + (to.0 - from.0) * t;
            let cy = from.1 + (to.1 - from.1) * t;

            pointer_move(&mut app, cx, cy);
            app.frame();
            app.ui.prepare_frame();
            let _ = app.ui.scene.borrow_mut().flush();

            gpu.render(&app.ui.scene.borrow(), &all).expect("gpu render");
            let mut rgba = gpu.readback().expect("gpu readback");

            for px in rgba.chunks_exact_mut(4) {
                let a = px[3] as u32;
                for c in 0..3 {
                    px[c] = (px[c] as u32 + backdrop[c] as u32 * (255 - a) / 255).min(255) as u8;
                }
                px[3] = 255;
            }

            draw_cursor(&mut rgba, pw, ph, scale, cx, cy);

            if let Some(name) = keyframe {
                if i + 1 == count {
                    save_png(&out_dir.join(format!("{name}.png")), &rgba, pw, ph);
                }
            }

            stdin.write_all(&rgba).expect("write frame to ffmpeg");
            total_frames += 1;
        }
    }

    drop(stdin);
    let status = child.wait().expect("wait ffmpeg mp4");
    assert!(status.success(), "ffmpeg mp4 encoding failed: {status}");

    // Also encode a crisp 30fps inline-playable animated GIF (two-pass palettegen/paletteuse)
    let gif_path = out_dir.join("citations-demo.gif");
    let gif_status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-i", mp4_path.to_str().unwrap(),
            "-vf", "fps=25,scale=760:-1:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3",
            gif_path.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()
        .expect("spawn ffmpeg for gif");
    assert!(gif_status.success(), "ffmpeg gif encoding failed: {gif_status}");

    println!(
        "record_citations_demo_video: rendered {} frames -> {} & {}",
        total_frames,
        mp4_path.display(),
        gif_path.display()
    );
}
