use zeronium_visual::{Align, Chart, ChartKind, TextSize, Weight};

use super::Rgba;
use super::paint::{Face, Paint, TextCtx};
use super::palette::Palette;

const AXIS_GAP: f32 = 8.0;
pub(crate) const LEGEND_GAP: f32 = 8.0;
const LEGEND_GAP_X: f32 = 14.0;
const LEGEND_GAP_Y: f32 = 2.0;
const SWATCH: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Hover {
    pub category: Option<usize>,
    pub point: Option<(usize, usize)>,
}

fn domain(lo: f64, hi: f64, include_zero: bool) -> (f64, f64, Vec<f64>) {
    let (mut lo, mut hi) = (lo, hi);
    if include_zero {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }
    if !lo.is_finite() || !hi.is_finite() {
        return (0.0, 1.0, vec![0.0, 1.0]);
    }
    if (hi - lo).abs() < f64::EPSILON {
        hi = lo + lo.abs().max(1.0);
    }
    let ticks = zeronium_visual::nice_ticks(lo, hi, 4);
    let step = if ticks.len() > 1 {
        ticks[1] - ticks[0]
    } else {
        (hi - lo).max(1.0)
    };
    let lo = (lo / step).floor() * step;
    let hi = (hi / step).ceil() * step;
    (lo, hi, zeronium_visual::nice_ticks(lo, hi, 4))
}

fn value_range(chart: &Chart) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    if chart.kind == ChartKind::Scatter {
        for (_, y) in chart.series.iter().flat_map(|s| &s.points) {
            lo = lo.min(*y);
            hi = hi.max(*y);
        }
    } else if chart.stacked {
        let n = chart
            .series
            .iter()
            .map(|s| s.values.len())
            .max()
            .unwrap_or(0);
        for i in 0..n {
            let (mut pos, mut neg) = (0.0, 0.0);
            for s in &chart.series {
                match s.values.get(i).copied().flatten() {
                    Some(v) if v >= 0.0 => pos += v,
                    Some(v) => neg += v,
                    None => {}
                }
            }
            lo = lo.min(neg);
            hi = hi.max(pos);
        }
    } else {
        for v in chart.series.iter().flat_map(|s| s.values.iter().flatten()) {
            lo = lo.min(*v);
            hi = hi.max(*v);
        }
    }
    for rule in &chart.rules {
        lo = lo.min(rule.value);
        hi = hi.max(rule.value);
    }
    (chart.y_min.unwrap_or(lo), chart.y_max.unwrap_or(hi))
}

fn categories(chart: &Chart) -> usize {
    chart.categories()
}

/// A bar cut off at a fixed max ends in a short cap above a gap, the usual broken-bar cue.
const BREAK_CAP: f32 = 3.0;
const BREAK_GAP: f32 = 3.0;

fn labelled_marks(chart: &Chart) -> bool {
    chart.marks.iter().any(|m| !m.label.is_empty())
}

fn x_extent(chart: &Chart) -> (f64, f64) {
    chart
        .series
        .iter()
        .flat_map(|s| &s.points)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (x, _)| {
            (lo.min(*x), hi.max(*x))
        })
}

fn xs() -> Face {
    Face::new(TextSize::Xs, Weight::Regular)
}

fn sm(weight: Weight) -> Face {
    Face::new(TextSize::Sm, weight)
}

fn measure(ctx: &mut TextCtx, text: &str, face: Face) -> f32 {
    ctx.line(text, face, Rgba::default()).natural()
}

fn show_legend(chart: &Chart) -> bool {
    chart.legend && chart.series.len() > 1 && chart.series.iter().any(|s| !s.name.is_empty())
}

fn flow(widths: &[f32], width: f32) -> Vec<(f32, usize)> {
    let (mut x, mut row) = (0.0f32, 0usize);
    widths
        .iter()
        .map(|w| {
            if x > 0.0 && x + w > width + 0.5 {
                x = 0.0;
                row += 1;
            }
            let at = (x, row);
            x += w + LEGEND_GAP_X;
            at
        })
        .collect()
}

pub(crate) fn legend_height(
    ctx: &mut TextCtx,
    _palette: &Palette,
    chart: &Chart,
    width: f32,
) -> f32 {
    let line = ctx.line_height(TextSize::Sm);
    if !show_legend(chart) {
        return line;
    }
    let widths: Vec<f32> = chart
        .series
        .iter()
        .map(|s| SWATCH + 6.0 + measure(ctx, &s.name, sm(Weight::Regular)))
        .collect();
    let rows = flow(&widths, width).last().map_or(0, |(_, row)| *row) + 1;
    rows as f32 * line + (rows - 1) as f32 * LEGEND_GAP_Y
}

struct Plan {
    plot: [f32; 4],
    lo: f64,
    hi: f64,
    ticks: Vec<f64>,
    x_lo: f64,
    x_hi: f64,
    x_ticks: Vec<f64>,
    label_stride: usize,
    /// Top of the strip above the plot that holds mark labels.
    strip: f32,
}

fn plan(ctx: &mut TextCtx, chart: &Chart, width: f32, legend: f32) -> Plan {
    let tick_line = ctx.line_height(TextSize::Xs);
    let scatter = chart.kind == ChartKind::Scatter;
    let horizontal = chart.kind == ChartKind::Bar && chart.horizontal;
    let (lo, hi) = value_range(chart);
    let (lo, hi, ticks) = domain(lo, hi, !scatter);
    let (x_lo, x_hi, x_ticks) = if scatter {
        let (a, b) = x_extent(chart);
        domain(a, b, false)
    } else {
        (0.0, 1.0, Vec::new())
    };
    let n = categories(chart).max(1);
    let left = if horizontal {
        chart
            .x
            .iter()
            .map(|l| measure(ctx, l, xs()))
            .fold(0.0, f32::max)
            .min(width * 0.35)
    } else {
        ticks
            .iter()
            .map(|t| measure(ctx, &chart.format.format(*t), xs()))
            .fold(0.0, f32::max)
    } + AXIS_GAP;
    let strip = legend + LEGEND_GAP;
    let top = strip
        + tick_line / 2.0
        + if labelled_marks(chart) {
            tick_line + 2.0
        } else {
            0.0
        };
    let bottom = tick_line + AXIS_GAP / 2.0;
    let right = if horizontal || scatter { 12.0 } else { 4.0 };
    let plot = [
        left,
        top,
        (width - left - right).max(0.0),
        (legend + LEGEND_GAP + chart.height - bottom - top).max(0.0),
    ];
    let label_stride = if horizontal || scatter {
        1
    } else {
        let widest = chart
            .x
            .iter()
            .map(|l| measure(ctx, l, xs()))
            .fold(0.0, f32::max)
            + 12.0;
        let band = plot[2] / n as f32;
        ((widest / band.max(1.0)).ceil() as usize).max(1)
    };
    Plan {
        plot,
        lo,
        hi,
        ticks,
        x_lo,
        x_hi,
        x_ticks,
        label_stride,
        strip,
    }
}

pub(crate) fn hover_at(
    ctx: &mut TextCtx,
    chart: &Chart,
    width: f32,
    legend: f32,
    [x, y]: [f32; 2],
) -> Hover {
    let plan = plan(ctx, chart, width, legend);
    let [px, py, pw, ph] = plan.plot;
    if pw <= 0.0 || ph <= 0.0 {
        return Hover::default();
    }
    let n = categories(chart);
    if chart.kind == ChartKind::Scatter {
        let mut best: Option<(f32, usize, usize)> = None;
        for (s, series) in chart.series.iter().enumerate() {
            for (p, (vx, vy)) in series.points.iter().enumerate() {
                let sx = px + pw * ((vx - plan.x_lo) / (plan.x_hi - plan.x_lo)) as f32;
                let sy = py + ph * (1.0 - ((vy - plan.lo) / (plan.hi - plan.lo)) as f32);
                let d = (sx - x).hypot(sy - y);
                if d < 24.0 && best.is_none_or(|(bd, _, _)| d < bd) {
                    best = Some((d, s, p));
                }
            }
        }
        return Hover {
            category: None,
            point: best.map(|(_, s, p)| (s, p)),
        };
    }
    let along = if chart.horizontal && chart.kind == ChartKind::Bar {
        (y - py) / ph
    } else {
        (x - px) / pw
    };
    let ix = if chart.kind == ChartKind::Bar || n <= 1 {
        (along * n as f32).floor()
    } else {
        (along * (n - 1) as f32).round()
    };
    Hover {
        category: (0.0..n as f32).contains(&ix).then_some(ix as usize),
        point: None,
    }
}

pub(crate) fn paint(
    ctx: &mut TextCtx,
    palette: &Palette,
    chart: &Chart,
    width: f32,
    legend: f32,
    hover: Hover,
) -> Paint {
    let mut out = Paint::default();
    paint_legend(&mut out, ctx, palette, chart, width, legend, hover);
    let plan = plan(ctx, chart, width, legend);
    paint_plot(&mut out, ctx, palette, chart, &plan, hover);
    out
}

struct LegendItem {
    swatch: Option<Rgba>,
    name: String,
    value: Option<String>,
    weight: Weight,
    color: Rgba,
}

impl LegendItem {
    fn text(name: String, weight: Weight, color: Rgba) -> Self {
        Self {
            swatch: None,
            name,
            value: None,
            weight,
            color,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_legend(
    out: &mut Paint,
    ctx: &mut TextCtx,
    palette: &Palette,
    chart: &Chart,
    width: f32,
    band: f32,
    hover: Hover,
) {
    let line = ctx.line_height(TextSize::Sm);
    let mut items: Vec<LegendItem> = Vec::new();
    if let Some(label) = hover.category.and_then(|i| chart.x.get(i)) {
        items.push(LegendItem::text(
            label.clone(),
            Weight::Medium,
            palette.text,
        ));
    }
    if let Some((s, p)) = hover.point {
        let (x, y) = chart.series[s].points[p];
        let text = format!("{} · {}", chart.x_format.format(x), chart.format.format(y));
        items.push(LegendItem::text(text, Weight::Regular, palette.text));
    }
    if show_legend(chart) || hover.category.is_some() {
        for series in &chart.series {
            items.push(LegendItem {
                swatch: Some(palette.color(series.color)),
                name: series.name.clone(),
                value: hover
                    .category
                    .and_then(|i| series.values.get(i).copied().flatten())
                    .map(|v| chart.format.format(v)),
                weight: Weight::Regular,
                color: palette.muted,
            });
        }
    }
    let widths: Vec<f32> = items
        .iter()
        .map(|item| {
            item.swatch.map_or(0.0, |_| SWATCH + 6.0)
                + measure(ctx, &item.name, sm(item.weight))
                + item
                    .value
                    .as_ref()
                    .map_or(0.0, |v| 6.0 + measure(ctx, v, sm(Weight::Regular)))
        })
        .collect();
    let rows = ((band + LEGEND_GAP_Y) / (line + LEGEND_GAP_Y))
        .floor()
        .max(1.0) as usize;
    for ((x, row), item) in flow(&widths, width).into_iter().zip(&items) {
        if row >= rows {
            break;
        }
        let top = row as f32 * (line + LEGEND_GAP_Y);
        let mut at = x;
        if let Some(swatch) = item.swatch {
            out.rect(at, top + (line - SWATCH) / 2.0, SWATCH, SWATCH, 2.0, swatch);
            at += SWATCH + 6.0;
        }
        at += out.label(
            ctx,
            &item.name,
            sm(item.weight),
            item.color,
            [at, top],
            Align::Start,
            Align::Start,
        );
        if let Some(value) = &item.value {
            out.label(
                ctx,
                value,
                sm(Weight::Regular),
                palette.text,
                [at + 6.0, top],
                Align::Start,
                Align::Start,
            );
        }
    }
}

fn paint_plot(
    out: &mut Paint,
    ctx: &mut TextCtx,
    palette: &Palette,
    chart: &Chart,
    plan: &Plan,
    hover: Hover,
) {
    let [ox, oy, pw, ph] = plan.plot;
    if pw <= 4.0 || ph <= 4.0 {
        return;
    }
    let horizontal = chart.kind == ChartKind::Bar && chart.horizontal;
    let n = categories(chart).max(1);
    let value_t = |v: f64| ((v - plan.lo) / (plan.hi - plan.lo)) as f32;
    let vy = |v: f64| oy + ph * (1.0 - value_t(v));
    let vx = |v: f64| ox + pw * value_t(v);
    let (grid, muted) = (palette.border, palette.muted);

    for tick in &plan.ticks {
        let label = chart.format.format(*tick);
        if horizontal {
            let x = vx(*tick);
            out.stroke([[x, oy], [x, oy + ph]], false, 1.0, None, grid);
            out.label(
                ctx,
                &label,
                xs(),
                muted,
                [x, oy + ph + AXIS_GAP / 2.0],
                Align::Center,
                Align::Start,
            );
        } else {
            let y = vy(*tick);
            out.stroke([[ox, y], [ox + pw, y]], false, 1.0, None, grid);
            out.label(
                ctx,
                &label,
                xs(),
                muted,
                [ox - AXIS_GAP, y],
                Align::End,
                Align::Center,
            );
        }
    }

    match chart.kind {
        ChartKind::Bar => {
            let band = if horizontal { ph } else { pw } / n as f32;
            if let Some(i) = hover.category {
                let start = if horizontal { oy } else { ox } + band * i as f32;
                if horizontal {
                    out.rect(ox, start, pw, band, 4.0, palette.wash);
                } else {
                    out.rect(start, oy, band, ph, 4.0, palette.wash);
                }
            }
            let groups = if chart.stacked {
                1
            } else {
                chart.series.len().max(1)
            };
            let inner = band * 0.72;
            let bar = (inner / groups as f32).max(1.0);
            for i in 0..n {
                let start = band * i as f32 + (band - inner) / 2.0;
                let (mut pos, mut neg) = (0.0f64, 0.0f64);
                for (s, series) in chart.series.iter().enumerate() {
                    let Some(v) = series.values.get(i).copied().flatten() else {
                        continue;
                    };
                    let (from, to) = if chart.stacked {
                        if v >= 0.0 {
                            pos += v;
                            (pos - v, pos)
                        } else {
                            neg += v;
                            (neg - v, neg)
                        }
                    } else {
                        (0.0f64.clamp(plan.lo, plan.hi), v)
                    };
                    let offset = if chart.stacked { 0.0 } else { bar * s as f32 };
                    let gap = if groups > 1 && !chart.stacked {
                        1.0
                    } else {
                        0.0
                    };
                    let radius = if chart.stacked { 0.0 } else { 2.0 };
                    let color = palette.color(series.color);
                    let cut = !chart.stacked && v > plan.hi;
                    let (from, to) = (from.clamp(plan.lo, plan.hi), to.clamp(plan.lo, plan.hi));
                    let thick = bar - gap;
                    if horizontal {
                        let y = oy + start + offset;
                        let (a, b) = (vx(from), vx(to));
                        let (x0, long) = (a.min(b), (a - b).abs());
                        if cut && long > BREAK_CAP + BREAK_GAP + 2.0 {
                            out.rect(x0, y, long - BREAK_CAP - BREAK_GAP, thick, radius, color);
                            out.rect(x0 + long - BREAK_CAP, y, BREAK_CAP, thick, 1.0, color);
                        } else {
                            out.rect(x0, y, long, thick, radius, color);
                        }
                    } else {
                        let x = ox + start + offset;
                        let (a, b) = (vy(from), vy(to));
                        let (y0, long) = (a.min(b), (a - b).abs());
                        if cut && long > BREAK_CAP + BREAK_GAP + 2.0 {
                            out.rect(x, y0, thick, BREAK_CAP, 1.0, color);
                            let below = y0 + BREAK_CAP + BREAK_GAP;
                            out.rect(x, below, thick, long - BREAK_CAP - BREAK_GAP, radius, color);
                        } else {
                            out.rect(x, y0, thick, long, radius, color);
                        }
                    }
                }
            }
            // Horizontal bar charts take no marks (the parser rejects them), only rules.
            let pos = |p: f32| ox + band * (p + 0.5);
            paint_annotations(out, ctx, palette, chart, plan, |at| pos(at as f32));
            if !chart.groups.is_empty() {
                paint_groups(out, ctx, palette, chart, plan, hover, pos);
                return;
            }
            for (i, label) in chart.x.iter().enumerate().take(n) {
                if i % plan.label_stride != 0 {
                    continue;
                }
                let center = band * (i as f32 + 0.5);
                if horizontal {
                    out.label(
                        ctx,
                        label,
                        xs(),
                        muted,
                        [ox - AXIS_GAP, oy + center],
                        Align::End,
                        Align::Center,
                    );
                } else {
                    out.label(
                        ctx,
                        label,
                        xs(),
                        muted,
                        [ox + center, oy + ph + AXIS_GAP / 2.0],
                        Align::Center,
                        Align::Start,
                    );
                }
            }
        }
        ChartKind::Line | ChartKind::Area => {
            let x_at = |i: usize| {
                if n <= 1 {
                    ox + pw / 2.0
                } else {
                    ox + pw * i as f32 / (n - 1) as f32
                }
            };
            if let Some(i) = hover.category {
                let x = x_at(i);
                out.stroke(
                    [[x, oy], [x, oy + ph]],
                    false,
                    1.0,
                    None,
                    palette.border_strong,
                );
            }
            let base = vy(0.0f64.clamp(plan.lo, plan.hi));
            // Points past a fixed min or max ride the plot's edge instead of leaving it.
            let vy = |v: f64| vy(v.clamp(plan.lo, plan.hi));
            for series in &chart.series {
                let color = palette.color(series.color);
                let mut runs: Vec<Vec<[f32; 2]>> = vec![Vec::new()];
                for (i, v) in series.values.iter().enumerate() {
                    match v {
                        Some(v) => runs.last_mut().expect("a run").push([x_at(i), vy(*v)]),
                        None => runs.push(Vec::new()),
                    }
                }
                for run in runs.iter().filter(|r| !r.is_empty()) {
                    if chart.kind == ChartKind::Area && run.len() > 1 {
                        let mut area = run.clone();
                        area.push([run[run.len() - 1][0], base]);
                        area.push([run[0][0], base]);
                        out.fill(area, color.alpha(0.22));
                    }
                    if run.len() == 1 {
                        out.dot(run[0], 2.5, color);
                    } else {
                        out.stroke(run.iter().copied(), false, 1.75, None, color);
                    }
                }
                if let Some(i) = hover.category
                    && let Some(Some(v)) = series.values.get(i)
                {
                    out.dot([x_at(i), vy(*v)], 3.5, color);
                }
            }
            let pos = |p: f32| {
                if n <= 1 {
                    ox + pw / 2.0
                } else {
                    ox + pw * p / (n - 1) as f32
                }
            };
            paint_annotations(out, ctx, palette, chart, plan, |at| pos(at as f32));
            if !chart.groups.is_empty() {
                paint_groups(out, ctx, palette, chart, plan, hover, pos);
                return;
            }
            for (i, label) in chart.x.iter().enumerate().take(n) {
                if i % plan.label_stride != 0 {
                    continue;
                }
                let align = if n > 1 && i == 0 {
                    Align::Start
                } else if n > 1 && i == n - 1 {
                    Align::End
                } else {
                    Align::Center
                };
                out.label(
                    ctx,
                    label,
                    xs(),
                    muted,
                    [x_at(i), oy + ph + AXIS_GAP / 2.0],
                    align,
                    Align::Start,
                );
            }
        }
        ChartKind::Scatter => {
            let sx = |x: f64| ox + pw * ((x - plan.x_lo) / (plan.x_hi - plan.x_lo)) as f32;
            for tick in &plan.x_ticks {
                let x = sx(*tick);
                out.stroke([[x, oy], [x, oy + ph]], false, 1.0, None, grid);
                out.label(
                    ctx,
                    &chart.x_format.format(*tick),
                    xs(),
                    muted,
                    [x, oy + ph + AXIS_GAP / 2.0],
                    Align::Center,
                    Align::Start,
                );
            }
            for (s, series) in chart.series.iter().enumerate() {
                let color = palette.color(series.color);
                for (ix, (x, y)) in series.points.iter().enumerate() {
                    let r = if hover.point == Some((s, ix)) {
                        5.0
                    } else {
                        3.0
                    };
                    out.dot([sx(*x), vy(*y)], r, color);
                }
            }
            paint_annotations(out, ctx, palette, chart, plan, |x| sx(x));
        }
    }
}

/// Rules (dashed lines at a value) and marks (solid lines at a category or x value, labelled in
/// the strip above the plot), drawn over the data. `mark_x` places a mark in pixels.
fn paint_annotations(
    out: &mut Paint,
    ctx: &mut TextCtx,
    palette: &Palette,
    chart: &Chart,
    plan: &Plan,
    mark_x: impl Fn(f64) -> f32,
) {
    let [ox, oy, pw, ph] = plan.plot;
    let horizontal = chart.kind == ChartKind::Bar && chart.horizontal;
    let t = |v: f64| ((v - plan.lo) / (plan.hi - plan.lo)) as f32;
    for rule in &chart.rules {
        if !(plan.lo..=plan.hi).contains(&rule.value) {
            continue;
        }
        let color = palette.color(rule.color);
        if horizontal {
            let x = ox + pw * t(rule.value);
            out.stroke([[x, oy], [x, oy + ph]], false, 1.0, Some(4.0), color);
            out.label(
                ctx,
                &rule.label,
                xs(),
                palette.muted,
                [x + 4.0, oy],
                Align::Start,
                Align::Start,
            );
        } else {
            let y = oy + ph * (1.0 - t(rule.value));
            out.stroke([[ox, y], [ox + pw, y]], false, 1.0, Some(4.0), color);
            out.label(
                ctx,
                &rule.label,
                xs(),
                palette.muted,
                [ox + pw, y - 3.0],
                Align::End,
                Align::End,
            );
        }
    }
    let labelled = labelled_marks(chart);
    let mut shown = Vec::new();
    for mark in &chart.marks {
        let x = mark_x(mark.at);
        if !x.is_finite() || x < ox - 0.5 || x > ox + pw + 0.5 {
            continue;
        }
        let from = if labelled { plan.strip } else { oy };
        out.stroke(
            [[x, from], [x, oy + ph]],
            false,
            1.5,
            None,
            palette.color(mark.color),
        );
        if !mark.label.is_empty() {
            shown.push(MarkLabel {
                x,
                w: measure(ctx, &mark.label, xs()),
                text: &mark.label,
                before: false,
            });
        }
    }
    for l in place_marks(shown, ox + pw) {
        let (at, align) = if l.before {
            (l.x - LABEL_PAD, Align::End)
        } else {
            (l.x + LABEL_PAD, Align::Start)
        };
        out.label(
            ctx,
            l.text,
            xs(),
            palette.muted,
            [at, plan.strip],
            align,
            Align::Start,
        );
    }
}

const LABEL_PAD: f32 = 4.0;
const LABEL_SPACE: f32 = 8.0;

#[derive(Debug, Clone, PartialEq)]
struct MarkLabel<'a> {
    x: f32,
    w: f32,
    text: &'a str,
    before: bool,
}

impl MarkLabel<'_> {
    fn span(&self, before: bool) -> (f32, f32) {
        if before {
            (self.x - LABEL_PAD - self.w, self.x - LABEL_PAD)
        } else {
            (self.x + LABEL_PAD, self.x + LABEL_PAD + self.w)
        }
    }
}

/// Mark labels sit right of their line when that fits, else left of it. A label that would
/// overlap one already placed flips the previous label to the left once, and is dropped if it
/// still can't fit, so labels never print over each other. Mirrors `place_marks` in the desktop
/// `ds/chart.luau`.
fn place_marks(mut items: Vec<MarkLabel<'_>>, width: f32) -> Vec<MarkLabel<'_>> {
    items.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut placed: Vec<MarkLabel> = Vec::new();
    fn fits(
        placed: &[MarkLabel],
        l: &MarkLabel,
        before: bool,
        skip: Option<usize>,
        width: f32,
    ) -> bool {
        let (a, b) = l.span(before);
        if a < 0.0 || b > width {
            return false;
        }
        placed.iter().enumerate().all(|(i, p)| {
            let (pa, pb) = p.span(p.before);
            Some(i) == skip || !(a < pb + LABEL_SPACE && b > pa - LABEL_SPACE)
        })
    }
    let side = |placed: &[MarkLabel], l: &MarkLabel| {
        if fits(placed, l, false, None, width) {
            Some(false)
        } else if fits(placed, l, true, None, width) {
            Some(true)
        } else {
            None
        }
    };
    for mut l in items {
        let mut before = side(&placed, &l);
        let last = placed.len().checked_sub(1);
        if before.is_none()
            && let Some(last) = last
            && !placed[last].before
            && fits(&placed, &placed[last], true, Some(last), width)
        {
            placed[last].before = true;
            before = side(&placed, &l);
            if before.is_none() {
                placed[last].before = false;
            }
        }
        if let Some(before) = before {
            l.before = before;
            placed.push(l);
        }
    }
    placed
}

/// Grouped categories (hours under their day): a dotted line between groups and one label per
/// group, thinned when the narrowest group can't fit the widest label. `pos` maps a 0-based
/// category position (fractions between categories) to pixels.
fn paint_groups(
    out: &mut Paint,
    ctx: &mut TextCtx,
    palette: &Palette,
    chart: &Chart,
    plan: &Plan,
    hover: Hover,
    pos: impl Fn(f32) -> f32,
) {
    let [_, oy, _, ph] = plan.plot;
    let span_px =
        |start: usize, span: usize| pos(start as f32 + span as f32 - 0.5) - pos(start as f32 - 0.5);
    let widest = chart
        .groups
        .iter()
        .map(|g| measure(ctx, &g.label, xs()))
        .fold(0.0, f32::max);
    let narrowest = chart
        .groups
        .iter()
        .map(|g| span_px(g.start, g.span))
        .fold(f32::INFINITY, f32::min);
    let every = (((widest + 12.0) / narrowest.max(1.0)).ceil() as usize).max(1);
    for (gi, group) in chart.groups.iter().enumerate() {
        if group.start > 0 {
            let x = pos(group.start as f32 - 0.5);
            out.stroke(
                [[x, oy], [x, oy + ph]],
                false,
                1.0,
                Some(2.0),
                palette.border,
            );
        }
        if gi % every != 0 {
            continue;
        }
        let inside = hover
            .category
            .is_some_and(|i| (group.start..group.start + group.span).contains(&i));
        let center = pos(group.start as f32 + (group.span as f32 - 1.0) / 2.0);
        out.label(
            ctx,
            &group.label,
            xs(),
            if inside { palette.text } else { palette.muted },
            [center, oy + ph + AXIS_GAP / 2.0],
            Align::Center,
            Align::Start,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_include_zero_for_bars_and_land_on_ticks() {
        let (lo, hi, ticks) = domain(12.0, 87.0, true);
        assert_eq!((lo, hi), (0.0, 100.0));
        assert_eq!(ticks.first(), Some(&0.0));
        assert_eq!(ticks.last(), Some(&100.0));
        let (lo, hi, _) = domain(-3.0, 7.0, false);
        assert!(lo <= -3.0 && hi >= 7.0);
    }

    fn label(x: f32, w: f32) -> MarkLabel<'static> {
        MarkLabel {
            x,
            w,
            text: "",
            before: false,
        }
    }

    #[test]
    fn mark_labels_flip_or_drop_instead_of_overlapping() {
        // Room on the right: both labels go right of their lines.
        let wide = place_marks(vec![label(400.0, 100.0), label(100.0, 100.0)], 800.0);
        assert_eq!(
            wide.iter().map(|l| (l.x, l.before)).collect::<Vec<_>>(),
            [(100.0, false), (400.0, false)]
        );
        // Narrow: the second can't go right or left of its line, so the first flips left.
        let narrow = place_marks(vec![label(300.0, 120.0), label(440.0, 120.0)], 470.0);
        assert_eq!(
            narrow.iter().map(|l| (l.x, l.before)).collect::<Vec<_>>(),
            [(300.0, true), (440.0, true)]
        );
        // No room at all for a third: it's dropped.
        let crowded = place_marks(
            vec![label(100.0, 90.0), label(120.0, 90.0), label(140.0, 90.0)],
            240.0,
        );
        assert_eq!(crowded.len(), 2);
    }

    #[test]
    fn legend_entries_flow_onto_new_rows() {
        let at = flow(&[40.0, 40.0, 40.0], 100.0);
        assert_eq!(at, vec![(0.0, 0), (54.0, 0), (0.0, 1)]);
    }
}
