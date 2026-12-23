use std::path::{Path, PathBuf};

use zgx::scene::{Layout, NodeId, NodeKind, Rect, Scene};
use zgx_gpu::GpuRenderer;
use zgx_script::{ScriptHost, testing::TestApp};

struct Shot {
    name: String,
    script: PathBuf,
    size: (f32, f32),
    crop: Option<String>,
    steps: Vec<Step>,
}

enum Step {
    Wait(u64),
    Command(String),
    Click(String),
    Type(String, String),
    Key(String),
    Hover(String),
    State(String, serde_json::Value),
}

fn ui_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui")
}

fn parse(spec: &str, dark: bool) -> Shot {
    let mut parts = spec.split('|');
    let head = parts.next().unwrap_or_default();
    let (head, size) = match head.split_once('@') {
        Some((h, s)) => {
            let (w, hgt) = s.split_once('x').expect("a size is <w>x<h>");
            (h, (w.parse().expect("width"), hgt.parse().expect("height")))
        }
        None => (head, (1240., 820.)),
    };
    let mut steps = Vec::new();
    let mut crop = None;
    let (name, script) = if let Some(page) = head.strip_prefix("gallery:") {
        steps.push(Step::State("dark".into(), serde_json::json!(dark)));
        steps.push(Step::State("page".into(), serde_json::json!(page)));
        (format!("gallery-{page}"), ui_dir().join("gallery.luau"))
    } else if head.ends_with(".luau") {
        (head.trim_end_matches(".luau").replace('/', "-"), ui_dir().join(head))
    } else {
        (head.to_string(), ui_dir().join(format!("{head}_fixture.luau")))
    };
    let mut name = name;
    for part in parts {
        if let Some(target) = part.strip_prefix('#') {
            crop = Some(format!("#{target}"));
        } else if let Some(target) = part.strip_prefix('^') {
            steps.push(Step::Click(target.to_string()));
        } else if let Some(rest) = part.strip_prefix('?') {
            let (target, text) = rest.rsplit_once('=').expect("?<target>=<text>");
            steps.push(Step::Type(target.to_string(), text.to_string()));
        } else if let Some(key) = part.strip_prefix('>') {
            steps.push(Step::Key(key.to_string()));
        } else if let Some(target) = part.strip_prefix('*') {
            steps.push(Step::Hover(target.to_string()));
        } else if let Some(command) = part.strip_prefix('!') {
            steps.push(Step::Command(command.to_string()));
        } else if let Some(rest) = part.strip_prefix('=') {
            let (state, json) = rest.split_once(':').expect("=<state>:<json>");
            steps.push(Step::State(state.to_string(), serde_json::from_str(json).expect("a state's JSON")));
        } else if let Some(ms) = part.strip_prefix('+') {
            steps.push(Step::Wait(ms.parse().expect("+<milliseconds>")));
        } else if let Some(label) = part.strip_prefix('~') {
            name = format!("{name}-{label}");
        }
    }
    Shot { name, script, size, crop, steps }
}

fn hex(s: &str) -> [u8; 3] {
    let s = s.trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).expect("a #rrggbb backdrop");
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

fn layout_of(kind: &NodeKind) -> Option<Layout> {
    match kind {
        NodeKind::Container(l) => Some(*l),
        NodeKind::Panel { layout, .. } => Some(*layout),
        _ => None,
    }
}

fn is_painted(kind: &NodeKind) -> bool {
    match kind {
        NodeKind::Text { text, .. } => !text.trim().is_empty(),
        NodeKind::RichText { text } => !text.text().trim().is_empty(),
        NodeKind::Svg(_) | NodeKind::Image(_) | NodeKind::Canvas(_) => true,
        NodeKind::Panel { quad, .. } | NodeKind::Quad(quad) => {
            (quad.border_width > 0. && quad.border_color.3 > 0) || quad.fill.3 > 0
        }
        NodeKind::Rect(color) => color.3 > 0,
        _ => false,
    }
}

fn snippet(raw: &str) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(36).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

fn first_text(scene: &Scene, id: NodeId, depth: usize) -> Option<String> {
    if depth == 0 {
        return None;
    }
    match scene.kind(id) {
        NodeKind::Text { text, .. } if !text.trim().is_empty() => return Some(snippet(text)),
        NodeKind::RichText { text } if !text.text().trim().is_empty() => return Some(snippet(text.text())),
        _ => {}
    }
    for &child in scene.children(id) {
        if let Some(found) = first_text(scene, child, depth - 1) {
            return Some(found);
        }
    }
    None
}

fn describe_node(scene: &Scene, id: NodeId) -> String {
    match scene.kind(id) {
        NodeKind::Text { text, .. } => format!("text({:?})", snippet(text)),
        NodeKind::RichText { text } => format!("richtext({:?})", snippet(text.text())),
        NodeKind::Svg(_) => "svg".into(),
        NodeKind::Image(_) => "image".into(),
        NodeKind::Canvas(_) => "canvas".into(),
        NodeKind::Panel { .. } => match first_text(scene, id, 4) {
            Some(label) => format!("panel({label:?})"),
            None => "panel".into(),
        },
        NodeKind::Quad(_) => "quad".into(),
        NodeKind::Rect(_) => "rect".into(),
        NodeKind::Container(_) => "box".into(),
        #[cfg(target_os = "macos")]
        NodeKind::NativeSurface(_) => "surface".into(),
    }
}

fn collect_inflow_painted(scene: &Scene, id: NodeId, out: &mut Vec<(NodeId, Rect)>) {
    let Some(vb) = scene.visible_bounds(id) else {
        return;
    };
    if vb.width <= 0.5 || vb.height <= 0.5 {
        return;
    }
    if is_painted(scene.kind(id)) {
        out.push((id, vb));
    }
    for &child in scene.children(id) {
        if scene.style(child).absolute {
            continue;
        }
        collect_inflow_painted(scene, child, out);
    }
}

fn overlap(a: Rect, b: Rect) -> Option<(f32, f32)> {
    let w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    if w > 2.5 && h > 2.5 { Some((w, h)) } else { None }
}

fn has_negative_margin(style: &zgx::scene::Style) -> bool {
    style.margin.left < -0.5
        || style.margin.right < -0.5
        || style.margin.top < -0.5
        || style.margin.bottom < -0.5
}

fn walk_layout_checks(scene: &Scene, id: NodeId, findings: &mut Vec<String>) {
    if scene.visible_bounds(id).is_none() {
        return;
    }
    let p_style = scene.style(id);
    if let Some(layout @ (Layout::Row | Layout::Column)) = layout_of(scene.kind(id))
        && p_style.gap >= -0.5
    {
        let inflow: Vec<NodeId> = scene
            .children(id)
            .iter()
            .copied()
            .filter(|&c| {
                let s = scene.style(c);
                !s.absolute && !has_negative_margin(&s) && scene.visible_bounds(c).is_some()
            })
            .collect();
        if inflow.len() >= 2 {
            let painted: Vec<Vec<(NodeId, Rect)>> = inflow
                .iter()
                .map(|&c| {
                    let mut items = Vec::new();
                    collect_inflow_painted(scene, c, &mut items);
                    items
                })
                .collect();
            let axis = if layout == Layout::Row { "Row" } else { "Column" };
            for i in 0..inflow.len() {
                for j in (i + 1)..inflow.len() {
                    let mut worst: Option<(NodeId, Rect, NodeId, Rect, f32, f32)> = None;
                    for &(a_id, a_rect) in &painted[i] {
                        for &(b_id, b_rect) in &painted[j] {
                            if let Some((ow, oh)) = overlap(a_rect, b_rect) {
                                let area = ow * oh;
                                if worst.is_none_or(|(_, _, _, _, ww, wh)| area > ww * wh) {
                                    worst = Some((a_id, a_rect, b_id, b_rect, ow, oh));
                                }
                            }
                        }
                    }
                    if let Some((a_id, a_r, b_id, b_r, ow, oh)) = worst {
                        findings.push(format!(
                            "overlap in {axis}: {} [{:.0},{:.0} {:.0}x{:.0}] collides with {} [{:.0},{:.0} {:.0}x{:.0}] ({:.0}x{:.0}px)",
                            describe_node(scene, a_id),
                            a_r.x,
                            a_r.y,
                            a_r.width,
                            a_r.height,
                            describe_node(scene, b_id),
                            b_r.x,
                            b_r.y,
                            b_r.width,
                            b_r.height,
                            ow,
                            oh,
                        ));
                    }
                }
            }
        }
    }
    for &child in scene.children(id) {
        walk_layout_checks(scene, child, findings);
    }
}

fn check_layout(scene: &Scene) -> Vec<String> {
    let mut findings = Vec::new();
    walk_layout_checks(scene, scene.root(), &mut findings);
    findings
}

fn take(shot: &Shot, out: &Path, scale: f32, dark: bool) -> Result<PathBuf, String> {
    let script = shot.script.clone();
    let app = TestApp::try_new(|runtime| {
        let host = crate::plugins::lend_design_system(ScriptHost::new(runtime, script.clone()), &script);
        host.action("appearance", |_| {});
        host.action("close", |_| {});
        zgx_run::install_fetcher(&host);
        crate::plugins::dev_plugins(&host);
        crate::visuals::register(&host);
        host.shared("audit.dark", dark);
        host.shared("zgx.window.size", zgx_script::window_size_value(shot.size.0, shot.size.1));
        host
    })
    .map_err(|e| format!("{}: {e}", shot.name))?;
    let (w, h) = shot.size;
    crate::citations::install(&app.host, app.ui.downgrade());
    app.ui.scene.borrow_mut().resize(w, h);
    let mut gpu = GpuRenderer::new((w * scale).round() as u32, (h * scale).round() as u32).map_err(|e| format!("GPU: {e:?}"))?;
    gpu.set_scale_factor(scale);
    for font in crate::fonts() {
        font.map_err(|e| e.to_string())?.install(&mut gpu.text_system().borrow_mut());
    }
    if let Ok(language) = std::env::var("AUDIT_TEXT_LANGUAGE") {
        gpu.text_system().borrow_mut().set_language(Some(&language));
    }
    gpu.install_text(&mut app.ui.scene.borrow_mut());
    app.ui.refresh_text_geometry();
    app.frames(10);
    let mut app = app;
    let wait = |app: &mut TestApp| {
        if let Some(ms) = std::env::var("AUDIT_WAIT_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(50));
                app.frames(1);
            }
            app.frames(10);
        }
    };
    wait(&mut app);
    for step in &shot.steps {
        match step {
            Step::Wait(ms) => {
                let end = std::time::Instant::now() + std::time::Duration::from_millis(*ms);
                while std::time::Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    app.frames(1);
                }
            }
            Step::Click(target) => {
                app.target(target).map_err(|e| format!("{}: click {target}: {e}", shot.name))?;
                app.click(target);
            }
            Step::Type(target, text) => {
                app.target(target)
                    .map_err(|e| format!("{}: type into {target}: {e}", shot.name))?;
                app.type_text(target, text);
            }
            Step::Key(key) => {
                app.keys(key);
            }
            Step::Hover(target) => {
                app.target(target).map_err(|e| format!("{}: hover {target}: {e}", shot.name))?;
                app.hover(target);
            }
            Step::Command(id) => {
                if !app.host.run_command(id) {
                    return Err(format!("{}: no command `{id}`", shot.name));
                }
            }
            Step::State(name, value) => {
                app.host
                    .set_state(name, crate::plugins::json_value(value))
                    .map_err(|e| format!("{}: {name}: {e}", shot.name))?;
            }
        }
        app.settle();
        app.frames(10);
    }
    app.frames(90);
    wait(&mut app);
    if let Some(error) = app.error() {
        eprintln!("audit_shots: {}: script error: {error}", shot.name);
        if std::env::var_os("AUDIT_STRICT_ERRORS").is_some() {
            return Err(format!("{}: script error: {error}", shot.name));
        }
    }
    app.ui.prepare_frame();
    let report = app.ui.scene.borrow_mut().flush();
    let _ = report;
    let layout_findings = if std::env::var_os("AUDIT_CHECK_LAYOUT").is_some()
        || std::env::var_os("AUDIT_STRICT_LAYOUT").is_some()
    {
        let findings = check_layout(&app.ui.scene.borrow());
        for finding in &findings {
            eprintln!("audit_shots: {}: LAYOUT {finding}", shot.name);
        }
        findings
    } else {
        Vec::new()
    };
    let all = [zgx::scene::Rect { x: 0., y: 0., width: w, height: h }];
    gpu.render(&app.ui.scene.borrow(), &all).map_err(|e| format!("render: {e:?}"))?;
    let mut rgba = gpu.readback().map_err(|e| format!("readback: {e:?}"))?;
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);

    let back = hex(&std::env::var("AUDIT_BACKDROP").unwrap_or_else(|_| if dark { "#1d1d22" } else { "#e9e9ee" }.into()));
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        for c in 0..3 {
            px[c] = (px[c] as u32 + back[c] as u32 * (255 - a) / 255).min(255) as u8;
        }
        px[3] = 255;
    }

    let (mut x0, mut y0, mut cw, mut ch) = (0u32, 0u32, pw, ph);
    if let Some(target) = &shot.crop {
        let node = app.target(target).map_err(|e| format!("{}: crop {target}: {e}", shot.name))?;
        let b = app.ui.scene.borrow().bounds(node);
        x0 = ((b.x * scale).max(0.)) as u32;
        y0 = ((b.y * scale).max(0.)) as u32;
        cw = ((b.width * scale) as u32).min(pw - x0);
        ch = ((b.height * scale) as u32).min(ph - y0);
    }
    let mut cropped = Vec::with_capacity((cw * ch * 4) as usize);
    for row in y0..y0 + ch {
        let start = ((row * pw + x0) * 4) as usize;
        cropped.extend_from_slice(&rgba[start..start + (cw * 4) as usize]);
    }
    let path = out.join(format!("{}.png", shot.name));
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), cw, ch);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&cropped).map_err(|e| e.to_string())?;
    if !layout_findings.is_empty() && std::env::var_os("AUDIT_STRICT_LAYOUT").is_some() {
        return Err(format!(
            "{}: {} layout overlap(s) (image saved to {}):\n  {}",
            shot.name,
            layout_findings.len(),
            path.display(),
            layout_findings.join("\n  "),
        ));
    }
    Ok(path)
}

#[test]
#[ignore = "run on purpose: writes pictures for the visual audit"]
fn audit_shots() {
    let out = PathBuf::from(std::env::var("AUDIT_OUT").expect("AUDIT_OUT: where the pictures go"));
    std::fs::create_dir_all(&out).unwrap();
    let scale: f32 = std::env::var("AUDIT_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.);
    let dark = std::env::var_os("AUDIT_LIGHT").is_none();
    let shots = std::env::var("AUDIT_SHOTS").expect("AUDIT_SHOTS: the shots, comma-separated");
    let mut failed = Vec::new();
    let mut specs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in shots.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            ',' if !quoted => specs.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    specs.push(current);
    for spec in specs.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let shot = parse(spec, dark);
        match take(&shot, &out, scale, dark) {
            Ok(path) => println!("audit_shots: {}", path.display()),
            Err(error) => {
                println!("audit_shots: FAILED {error}");
                failed.push(error);
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
