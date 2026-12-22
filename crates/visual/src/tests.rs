use std::time::Instant;

use super::*;

fn text_of(node: &Node) -> String {
    match &node.kind {
        NodeKind::Text(text) => text.spans.iter().map(|s| s.text.as_str()).collect(),
        _ => children(node).map(text_of).collect::<Vec<_>>().join("|"),
    }
}

fn find<'a>(node: &'a Node, pred: &dyn Fn(&Node) -> bool) -> Option<&'a Node> {
    if pred(node) {
        return Some(node);
    }
    children(node).find_map(|child| find(child, pred))
}

#[test]
fn a_view_renders_and_handlers_change_state() {
    let mut visual = Visual::load(
        r#"
        local s = ui.state { tab = "p95" }
        return function()
          return ui.column { gap = 12,
            ui.text { "Latency ", ui.span { s.tab, weight = 600, color = "accent" }, size = "lg" },
            ui.tabs { options = { "p95", "p99" }, value = s.tab, on_change = function(v) s.tab = v end },
          }
        end
        "#,
        1,
    )
    .unwrap();
    let tree = visual.render().unwrap();
    assert_eq!(text_of(&tree), "Latency p95|");
    let tabs = find(&tree, &|n| matches!(n.kind, NodeKind::Tabs { .. })).unwrap();
    let NodeKind::Tabs { on_change, .. } = tabs.kind else {
        unreachable!()
    };
    visual
        .call(on_change, HandlerArg::Text("p99".into()))
        .unwrap();
    assert_eq!(text_of(&visual.render().unwrap()), "Latency p99|");
}

#[test]
fn a_script_may_return_a_static_node() {
    let mut visual = Visual::load(r#"return ui.text "hello""#, 1).unwrap();
    assert_eq!(text_of(&visual.render().unwrap()), "hello");
}

#[test]
fn style_rules_are_enforced_with_reasons() {
    for (script, needle) in [
        (
            r##"return ui.text { "x", color = "#ff0000" }"##,
            "theme tokens",
        ),
        (
            r#"return ui.column { background = "accent" }"#,
            "no containers",
        ),
        (
            r#"return ui.text { "x", font = "Comic Sans" }"#,
            "interface font",
        ),
        (r#"return ui.text { "x", size = "40px" }"#, "type scale"),
        (r#"return ui.row { colour = "x" }"#, "has no 'colour'"),
        (
            r#"return ui.chart { type = "pie", series = {} }"#,
            "ui.canvas",
        ),
        (
            r#"return ui.canvas { draw = function() end }"#,
            "needs height",
        ),
    ] {
        let err = Visual::load(script, 1)
            .and_then(|mut v| v.render())
            .unwrap_err();
        assert!(err.message.contains(needle), "{script}: {}", err.message);
    }
}

#[test]
fn the_sandbox_has_no_io_and_bounds_time_and_memory() {
    for script in [
        "return os.execute('true')",
        "return io.open('/etc/passwd')",
        "return require('x')",
    ] {
        assert!(Visual::load(script, 1).is_err(), "{script}");
    }
    let started = Instant::now();
    let err = Visual::load("while true do end", 1).err().unwrap();
    assert!(err.message.contains("time budget"), "{}", err.message);
    assert!(started.elapsed() < Duration::from_secs(2));

    let err = Visual::load(
        "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end",
        1,
    )
    .err()
    .unwrap();
    assert!(
        err.message.contains("MB") || err.message.contains("time budget"),
        "{}",
        err.message
    );
    assert!(Visual::load("ui.text = nil return ui.text 'x'", 1).is_err());
}

#[test]
fn a_bytecode_script_is_refused() {
    let script = ["return { kind = 'text' }", "return 7", "return nil", "return {}", "return 'x'"]
        .iter()
        .find_map(|source| {
            for level in 0..=2 {
                let bytes = mlua::chunk::Compiler::new().set_optimization_level(level).compile(source).unwrap();
                if let Ok(text) = String::from_utf8(bytes) {
                    return Some(text);
                }
            }
            None
        })
        .expect("a chunk whose bytecode is UTF-8");
    let err = Visual::load(&script, 1).err().expect("bytecode was run");
    assert!(err.message.contains("binary chunk"), "{}", err.message);
    let err = Visual::load("\u{6}\u{3}\u{1}garbage", 1).err().expect("garbage bytecode was loaded");
    assert!(err.message.contains("binary chunk"), "{}", err.message);
}

#[test]
fn random_data_is_stable_across_renders() {
    let script = r#"
        return function() return ui.text { tostring(math.random(1, 1000000)) } end
    "#;
    let mut a = Visual::load(script, 7).unwrap();
    let first = text_of(&a.render().unwrap());
    assert_eq!(first, text_of(&a.render().unwrap()));
    let mut b = Visual::load(script, 7).unwrap();
    assert_eq!(first, text_of(&b.render().unwrap()));
}

#[test]
fn canvases_record_theme_colored_commands() {
    let mut visual = Visual::load(
        r#"
        return ui.canvas { height = 120, draw = function(g, w, h)
          g:line(0, h, w, 0, { color = "border" })
          g:rect(10, 10, 40, 20, { fill = "chart2", radius = 4 })
          g:circle(w / 2, h / 2, 8, { color = ui.color("accent", 0.5) })
          g:arc(60, 60, 30, 0, math.pi, { fill = "chart3", inner = 20 })
          g:text(w, 0, "label", { align = "end", color = "muted", size = "xs" })
        end }
        "#,
        1,
    )
    .unwrap();
    let tree = visual.render().unwrap();
    let NodeKind::Canvas(canvas) = &tree.kind else {
        panic!()
    };
    assert_eq!(canvas.height, 120.0);
    let commands = visual
        .draw_canvas(canvas.draw, 300.0, 120.0, 0.0, None)
        .unwrap();
    assert_eq!(commands.len(), 5);
    assert!(matches!(&commands[0], DrawCmd::Stroke { color, .. } if color.token == Token::Border));
    assert!(matches!(&commands[2], DrawCmd::Fill { color, .. } if color.alpha == 0.5));
    let DrawCmd::Text(text) = &commands[4] else {
        panic!()
    };
    assert_eq!((text.x, text.align), (300.0, Align::End));
}

#[test]
fn scenes_project_lit_depth_sorted_geometry() {
    let mut visual = Visual::load(
        r#"
        return ui.scene { height = 300, spin = 0.3, draw = function(s)
          s:grid { size = 4, step = 1 }
          s:surface { x = { -2, 2 }, z = { -2, 2 }, detail = 12,
            colors = { "chart1", "chart3" },
            f = function(x, z) return math.sin(x) * math.cos(z) end }
          s:box { at = { 0, 1.5, 0 }, size = 0.5, color = "chart2" }
          s:point({ 1, 1, 1 }, { hint = "peak" })
          s:point { at = { -1, 1, -1 }, color = "chart4" }
          s:label { at = { 0, 2, 0 }, text = "top" }
        end }
        "#,
        1,
    )
    .unwrap();
    let tree = visual.render().unwrap();
    let NodeKind::Scene(node) = &tree.kind else {
        panic!()
    };
    let scene = visual.draw_scene(node.draw, 0.0).unwrap();
    assert_eq!(scene.face_count(), 12 * 12 + 6);
    let projection = scene.project(
        Camera {
            yaw: node.yaw,
            pitch: node.pitch,
            zoom: node.zoom,
        },
        640.0,
        300.0,
    );
    assert!(matches!(projection.prims.last(), Some(Prim::Label { .. })));
    assert_eq!(projection.hints.len(), 1);
    let box_faces = projection
        .prims
        .iter()
        .filter(|p| matches!(p, Prim::Face { color, .. } if color.token == Token::Chart(1)))
        .count();
    assert!((1..=3).contains(&box_faces), "{box_faces}");
}

#[test]
fn charts_and_tables_parse() {
    let mut visual = Visual::load(
        r#"
        return ui.column {
          ui.chart { type = "line", height = 200, x = { "Mon", "Tue", "Wed" }, unit = "ms",
            series = { { name = "p95", values = { 120, 180, 140 } }, { name = "p99", values = { 200, nil, 260 } } } },
          ui.table { columns = { "Region", "p95" }, rows = { { "us-east", 182 }, { "eu-west", 140 } } },
          ui.row { ui.stat { value = "182 ms", label = "p95" }, ui.stat { value = 99.2, label = "uptime", tone = "success" } },
        }
        "#,
        1,
    )
    .unwrap();
    let tree = visual.render().unwrap();
    let chart = find(&tree, &|n| matches!(n.kind, NodeKind::Chart(_))).unwrap();
    let NodeKind::Chart(chart) = &chart.kind else {
        unreachable!()
    };
    assert_eq!(chart.series[1].values, [Some(200.0), None, Some(260.0)]);
    assert_eq!(chart.series[1].color, Color::token(Token::Chart(1)));
    let table = find(&tree, &|n| matches!(n.kind, NodeKind::Table(_))).unwrap();
    let NodeKind::Table(table) = &table.kind else {
        unreachable!()
    };
    assert_eq!(table.columns[1].align, Align::End);
}

fn chart_of(source: &str) -> Result<crate::Chart, String> {
    let mut visual = Visual::load(source, 1).map_err(|e| e.to_string())?;
    let tree = visual.render().map_err(|e| e.to_string())?;
    let node = find(&tree, &|n| matches!(n.kind, NodeKind::Chart(_))).unwrap();
    let NodeKind::Chart(chart) = &node.kind else {
        unreachable!()
    };
    Ok((**chart).clone())
}

#[test]
fn charts_take_groups_marks_and_rules() {
    let chart = chart_of(
        r#"
        local x, v = {}, {}
        for d, day in { "Tue", "Wed", "Thu" } do
          for h = 0, 23 do
            table.insert(x, day .. " " .. h)
            table.insert(v, h)
          end
        end
        return ui.chart { type = "bar", x = x, series = { { values = v } }, max = 20,
          groups = { { label = "Tue", span = 24 }, { "Wed", 24 }, { label = "Thu", span = 24 } },
          marks = { { x = 37, label = "drop", color = "danger" }, { x = "Thu 5" }, { 60.5, "between" } },
          rules = { { y = 10, label = "target" }, { 15 } } }
        "#,
    )
    .unwrap();
    let starts: Vec<_> = chart
        .groups
        .iter()
        .map(|g| (g.label.as_str(), g.start, g.span))
        .collect();
    assert_eq!(starts, [("Tue", 0, 24), ("Wed", 24, 24), ("Thu", 48, 24)]);
    let marks: Vec<_> = chart
        .marks
        .iter()
        .map(|m| (m.at, m.label.as_str()))
        .collect();
    assert_eq!(marks, [(36.0, "drop"), (53.0, ""), (59.5, "between")]);
    assert_eq!(chart.marks[0].color, Color::token(Token::Danger));
    assert_eq!(chart.marks[1].color, Color::token(Token::Accent));
    assert_eq!(chart.rules[0].value, 10.0);
    assert_eq!(chart.rules[1].color, Color::token(Token::Muted));
    assert_eq!(chart.y_max, Some(20.0));
}

#[test]
fn chart_annotations_explain_their_mistakes() {
    let err = |props: &str| {
        chart_of(&format!(
            r#"return ui.chart {{ type = "bar", x = {{ "a", "b", "c" }}, series = {{ {{ values = {{ 1, 2, 3 }} }} }}, {props} }}"#
        ))
        .unwrap_err()
    };
    assert!(err(r#"marks = { { x = "z" } }"#).contains("isn't one of x's labels"));
    assert!(err("marks = { { x = 9 } }").contains("outside the chart's 3 categories"));
    assert!(err("groups = { { label = \"a\", span = 4 } }").contains("only 3 categories"));
    assert!(err("groups = { { label = \"a\", span = 0 } }").contains("needs span"));
    assert!(err("rules = { { label = \"no value\" } }").contains("needs y"));
    assert!(err("marks = { { x = 1, at = 2 } }").contains("has no 'at'"));
    assert!(err("horizontal = true, groups = { { \"a\", 3 } }").contains("vertical"));
    assert!(err("horizontal = true, marks = { { x = 1 } }").contains("vertical"));
    let scatter = chart_of(
        r#"return ui.chart { type = "scatter", series = { { points = { { 1, 2 }, { 3, 4 } } } },
          marks = { { x = 2.5, label = "cutover" } } }"#,
    )
    .unwrap();
    assert_eq!(scatter.marks[0].at, 2.5);
}

#[test]
fn the_hover_advice_example_checks_clean() {
    check(
        r#"
        local s = ui.state { picked = false }
        return function()
          return ui.column { gap = 8,
            ui.row { hover = true, on_click = function() s.picked = "us-east, 182 ms" end, ui.text "us-east" },
            ui.text { s.picked or " " },
          }
        end
        "#,
        1,
    )
    .unwrap();
}

#[test]
fn check_exercises_every_control_and_reports_where_it_broke() {
    let report = check(
        r#"
        local s = ui.state { tab = "a", on = false, n = 1 }
        return function()
          return ui.column {
            ui.tabs { options = { "a", "b" }, value = s.tab, on_change = function(v) s.tab = v end },
            ui.toggle { label = "Log scale", value = s.on, on_change = function(v) s.on = v end },
            ui.slider { label = "Window", value = s.n, min = 1, max = 10, on_change = function(v) s.n = v end },
            ui.canvas { height = 100, animate = true, draw = function(g, w, h, t) g:line(0, 0, w * t, h) end },
          }
        end
        "#,
        1,
    )
    .unwrap();
    assert_eq!(report.interactions, 5);

    let err = check(
        r#"
        local s = ui.state { tab = "a" }
        return function()
          local body = s.tab == "a" and ui.text "fine" or ui.text { nil .. "boom" }
          return ui.column {
            ui.tabs { options = { "a", "b" }, value = s.tab, on_change = function(v) s.tab = v end },
            body,
          }
        end
        "#,
        1,
    )
    .unwrap_err();
    assert!(
        err.message.starts_with("after selecting tab 'b':"),
        "{}",
        err.message
    );
    assert!(err.message.contains("visual:4"), "{}", err.message);
}

#[test]
fn ticks_are_round() {
    assert_eq!(
        nice_ticks(0.0, 100.0, 5),
        [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]
    );
    assert_eq!(nice_ticks(0.0, 0.9, 4), [0.0, 0.2, 0.4, 0.6, 0.8]);
    assert_eq!(nice_ticks(5.0, 5.0, 4), [5.0]);
}

#[test]
fn shaders_bind_state_as_inputs_and_fail_with_their_line() {
    let report = check(
        r#"
        local s = ui.state { speed = 1 }
        return function()
          return ui.column {
            ui.slider { label = "Speed", value = s.speed, min = 0, max = 4, on_change = function(v) s.speed = v end },
            ui.shader { height = 240, orbit = true, inputs = { speed = s.speed }, code = [[
              void mainImage(out vec4 fragColor, in vec2 fragCoord) {
                vec2 uv = fragCoord / iResolution.xy;
                fragColor = vec4(uv, 0.5 + 0.5 * sin(iTime * speed + iCamera.x), 1.0);
              }
            ]] },
          }
        end
        "#,
        1,
    )
    .unwrap();
    assert!(report.interactions >= 1);

    let err = check(
        r#"
        return function()
          return ui.shader { height = 200, code = [[
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
  fragColor = vec4(missing, 1.0);
}
          ]] }
        end
        "#,
        1,
    )
    .unwrap_err();
    assert!(err.message.contains("shader line 2:"), "{}", err.message);
}

#[test]
fn shaders_default_to_light_and_keep_the_old_transparent_flag() {
    use crate::shader::Blend;
    let blend_of = |props: &str| {
        let mut visual = Visual::load(
            &format!(
                "return function() return ui.shader {{ height = 100, {props} code = [[void mainImage(out vec4 c, in vec2 p) {{ c = vec4(1.0); }}]] }} end"
            ),
            1,
        )
        .unwrap();
        match visual.render().unwrap().kind {
            NodeKind::Shader(shader) => shader.blend,
            _ => unreachable!(),
        }
    };
    assert_eq!(blend_of(""), Blend::Light);
    assert_eq!(blend_of("transparent = true,"), Blend::Alpha);
    assert_eq!(blend_of("transparent = false,"), Blend::Opaque);
    assert_eq!(blend_of("blend = \"opaque\","), Blend::Opaque);
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    ::image::RgbaImage::from_fn(width, height, |x, y| {
        ::image::Rgba([(x * 30) as u8, (y * 30) as u8, 200, 255])
    })
    .write_to(
        &mut std::io::Cursor::new(&mut out),
        ::image::ImageFormat::Png,
    )
    .unwrap();
    out
}

#[test]
fn scenes_place_models_textures_environments_and_sprites_from_assets() {
    let assets = Assets::new(
        [
            (
                "tri.glb".to_owned(),
                crate::model::tests::triangle_glb().into(),
            ),
            ("wood.png".to_owned(), png(4, 4).into()),
            ("sky.png".to_owned(), png(8, 4).into()),
        ]
        .into_iter()
        .collect(),
    );
    let source = r##"
        return ui.scene { height = 300, draw = function(s)
          s:environment { asset = "sky.png", intensity = 1.5 }
          s:model { asset = "tri.glb", fit = 1, rotate = { 0, 90, 0 } }
          s:model { asset = "tri.glb", at = { 3, 0, 0 }, color = "#00ff00", metal = 1 }
          s:box { at = { 0, -1, 0 }, texture = "wood.png" }
          s:sprite { at = { 0, 2, 0 }, size = 64, color = "#ffeedd", glow = 2 }
        end }
    "##;
    let mut visual = Visual::load(source, 1).unwrap().with_assets(assets.clone());
    let tree = visual.render().unwrap();
    let NodeKind::Scene(node) = &tree.kind else {
        panic!()
    };
    let scene = visual.draw_scene(node.draw, 0.0).unwrap();
    assert_eq!(scene.face_count(), 2 + 6);
    assert_eq!(scene.textures().len(), 2);
    assert_eq!(scene.environment().map(|e| e.intensity), Some(1.5));
    assert_eq!(scene.sprites().len(), 1);
    let faces: Vec<FaceView> = scene.face_views().collect();
    let fitted = &faces[0];
    for corner in fitted.corners {
        assert!(corner[0].abs() < 1e-5, "{corner:?}");
        assert!(corner[1].abs() <= 0.5 + 1e-5 && corner[2].abs() <= 0.5 + 1e-5);
    }
    assert_eq!(fitted.color.token, Token::Rgb(0xff0000));
    assert!(fitted.two_sided);
    assert_eq!(faces[1].color.token, Token::Rgb(0x00ff00));
    assert_eq!(faces[1].material.metalness, 1.0);
    assert_eq!(faces[1].material.roughness, 0.25);
    let boxed = &faces[2];
    assert_eq!(boxed.texture, Some(1));
    assert_eq!(boxed.uvs.map(|uv| uv.len()), Some(4));
    visual.draw_scene(node.draw, 1.0).unwrap();
    assert_eq!(assets.models.lock().unwrap().len(), 1);
    check_with_assets(source, 1, assets).unwrap();
}

#[test]
fn missing_and_broken_assets_fail_the_check_with_their_names() {
    let script =
        |body: &str| format!("return ui.scene {{ height = 200, draw = function(s) {body} end }}");
    let error = check(&script(r#"s:model { asset = "prism.glb" }"#), 1).unwrap_err();
    assert!(
        error.message.contains("no asset named 'prism.glb'"),
        "{}",
        error.message
    );
    let assets = Assets::new(
        [
            ("bad.png".to_owned(), b"nope".to_vec().into()),
            ("bad.glb".to_owned(), b"nope".to_vec().into()),
        ]
        .into_iter()
        .collect(),
    );
    let error = check_with_assets(
        &script(r#"s:box { at = {0,0,0}, texture = "bad.png" }"#),
        1,
        assets.clone(),
    )
    .unwrap_err();
    assert!(error.message.contains("bad.png"), "{}", error.message);
    let error =
        check_with_assets(&script(r#"s:model { asset = "bad.glb" }"#), 1, assets).unwrap_err();
    assert!(
        error.message.contains("model 'bad.glb'"),
        "{}",
        error.message
    );
}

#[test]
fn tight_luau_loop_is_fast_and_endless_loops_still_trip_watchdog() {
    // 500k iterations of tight arithmetic in Luau should finish well under the 250ms budget
    // now that `cb.interrupt` is NULL on the hot path and opt level 2 is enabled.
    let started = Instant::now();
    let mut visual = Visual::load(
        r#"
        local sum = 0
        for i = 1, 500000 do
          sum += i * 0.5
        end
        return function()
          local frame = 0
          for i = 1, 100000 do
            frame += i
          end
          return ui.text(tostring(math.floor(sum) + frame))
        end
        "#,
        1,
    )
    .unwrap();
    let tree = visual.render().unwrap();
    let elapsed = started.elapsed();
    assert_eq!(text_of(&tree), "67500175000");
    assert!(
        elapsed < Duration::from_millis(200),
        "tight loop took too long: {elapsed:?}"
    );

    // Endless loop inside render() trips the watchdog, and a subsequent valid call still works.
    let mut loopy = Visual::load(
        r#"
        local s = ui.state { spin = false }
        return function()
          if s.spin then
            while true do end
          end
          return ui.column {
            ui.toggle { label = "Spin", value = s.spin, on_change = function(v) s.spin = v end },
            ui.text "ok",
          }
        end
        "#,
        1,
    )
    .unwrap();
    let tree = loopy.render().unwrap();
    let toggle = find(&tree, &|n| matches!(n.kind, NodeKind::Toggle { .. })).unwrap();
    let NodeKind::Toggle { on_change, .. } = toggle.kind else {
        unreachable!()
    };
    loopy.call(on_change, HandlerArg::Bool(true)).unwrap();
    let spin_start = Instant::now();
    let err = loopy.render().unwrap_err();
    assert!(err.message.contains("time budget"), "{}", err.message);
    assert!(spin_start.elapsed() < Duration::from_secs(2));

    // After disarming, VM recovers cleanly and runs at normal speed again.
    loopy.call(on_change, HandlerArg::Bool(false)).unwrap();
    let recovered = loopy.render().unwrap();
    assert_eq!(text_of(&recovered), "|ok");
}

#[test]
fn model_material_overrides_apply_across_all_triangles_and_reject_bad_types() {
    // Build a 2-triangle, 2-material GLB with distinct base roughness/metalness.
    let positions: [f32; 18] = [
        0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, // tri 0
        2.0, 0.0, 0.0, 3.0, 0.0, 0.0, 2.0, 1.0, 0.0, // tri 1
    ];
    let bin: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
    let json_body = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
        "nodes":[{{"mesh":0}}],
        "meshes":[{{"primitives":[
            {{"attributes":{{"POSITION":0}},"material":0}},
            {{"attributes":{{"POSITION":1}},"material":1}}
        ]}}],
        "materials":[
            {{"pbrMetallicRoughness":{{"baseColorFactor":[1,0,0,1],"metallicFactor":0.2,"roughnessFactor":0.8}}}},
            {{"pbrMetallicRoughness":{{"baseColorFactor":[0,0,1,1],"metallicFactor":0.6,"roughnessFactor":0.05}}}}
        ],
        "accessors":[
            {{"bufferView":0,"byteOffset":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}},
            {{"bufferView":0,"byteOffset":36,"componentType":5126,"count":3,"type":"VEC3","min":[2,0,0],"max":[3,1,0]}}
        ],
        "bufferViews":[{{"buffer":0,"byteLength":{len}}}],
        "buffers":[{{"byteLength":{len}}}]}}"#,
        len = bin.len()
    );
    let mut json = json_body.into_bytes();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&bin);

    let assets = Assets::new([("pair.glb".to_owned(), glb.into())].into_iter().collect());

    let source = r#"
        return ui.scene { height = 200, draw = function(s)
          s:model { asset = "pair.glb", glass = true, glow = 1.5, ior = 2.0, dispersion = 0.25 }
          s:model { asset = "pair.glb", roughness = 0.4, metal = 0.9, glass = 0.3 }
        end }
    "#;
    let mut visual = Visual::load(source, 1).unwrap().with_assets(assets.clone());
    let NodeKind::Scene(node) = visual.render().unwrap().kind else {
        panic!()
    };
    let scene = visual.draw_scene(node.draw, 0.0).unwrap();
    let faces: Vec<FaceView> = scene.face_views().collect();
    assert_eq!(faces.len(), 4);
    // First model: glass = true clamps roughness to <= 0.08, preserves mat 1's 0.05 and distinct metalness.
    assert_eq!(faces[0].material.glass, 1.0);
    assert_eq!(faces[0].material.roughness, 0.08);
    assert_eq!(faces[0].material.metalness, 0.2);
    assert_eq!(faces[0].material.glow, 1.5);
    assert_eq!(faces[0].material.ior, 2.0);
    assert_eq!(faces[0].material.dispersion, 0.25);

    assert_eq!(faces[1].material.glass, 1.0);
    assert_eq!(faces[1].material.roughness, 0.05);
    assert_eq!(faces[1].material.metalness, 0.6);
    assert_eq!(faces[1].material.glow, 1.5);

    // Second model: numeric overrides apply uniformly across both materials.
    for face in &faces[2..4] {
        assert_eq!(face.material.roughness, 0.4);
        assert_eq!(face.material.metalness, 0.9);
        assert_eq!(face.material.glass, 0.3);
    }

    // Invalid material override type must still raise an error cleanly.
    let bad = r#"
        return ui.scene { height = 200, draw = function(s)
          s:model { asset = "pair.glb", roughness = "not-a-number" }
        end }
    "#;
    assert!(check_with_assets(bad, 1, assets).is_err());
}
