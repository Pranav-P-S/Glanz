//! Drawing primitives on top of egui's painter: gauges, smoothly scrolling graphs, chips, cards.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

use egui::{
    Color32, CornerRadius, CursorIcon, FontFamily, FontId, Id, Mesh, Painter, Pos2, Rect, Response, Sense,
    Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

use super::theme::{self, alpha, k, mix, shade};
use crate::platform::HistPoint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Ui,
    Title,
    Num,
}

pub fn font(f: Font, size: f32) -> FontId {
    match f {
        Font::Ui => FontId::new(size, FontFamily::Proportional),
        Font::Title => FontId::new(size, FontFamily::Name(theme::TITLE.into())),
        Font::Num => FontId::new(size, FontFamily::Monospace),
    }
}

/// Frame-rate independent exponential smoothing: values glide to each new sample.
#[derive(Default)]
pub struct Anim {
    map: HashMap<Id, f32>,
}

impl Anim {
    pub fn smooth(&mut self, id: Id, target: f32, speed: f32, dt: f32) -> f32 {
        if self.map.len() > 4096 {
            self.map.clear(); // stale per-process keys; a one-frame snap is invisible
        }
        let v = self.map.entry(id).or_insert(target);
        *v += (target - *v) * (1.0 - (-speed * dt).exp());
        if (target - *v).abs() < 1e-4 || !v.is_finite() {
            *v = target;
        }
        *v
    }
}

pub struct Gfx<'a> {
    pub ui: &'a Ui,
    pub p: Painter,
    pub now: f64,
    pub start: f64,
    pub dt: f32,
    /// Global opacity (card intro animation, dimmed strip)
    pub alpha: f32,
    pub anim: &'a mut Anim,
    /// A clickable item is under the pointer this frame.
    pub hot: bool,
    pub fahrenheit: bool,
    /// Seconds the graphs run behind real time (one sample interval), so new points glide in.
    pub lag: f64,
}

/// A graph line: value getter, colour, filled area under it.
pub type Line<'a> = (&'a dyn Fn(&HistPoint) -> f32, Color32, bool);

pub struct CardOut {
    pub outer: Rect,
    pub body: Rect,
}

impl Gfx<'_> {
    pub fn sm(&mut self, key: impl Hash + std::fmt::Debug, target: f32, speed: f32) -> f32 {
        self.anim.smooth(Id::unique(key), target, speed, self.dt)
    }

    pub fn c(&self, col: Color32, a: f32) -> Color32 {
        alpha(col, a * self.alpha)
    }

    pub fn tsize(&self, f: Font, size: f32, s: &str) -> Vec2 {
        self.p.layout_no_wrap(s.to_string(), font(f, size), Color32::WHITE).size()
    }

    /// Text anchored at (ax, ay) of its box (0 = left/top, 1 = right/bottom). Returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, f: Font, size: f32, pos: Pos2, col: Color32, s: &str, ax: f32, ay: f32) -> f32 {
        self.text_a(f, size, pos, col, s, ax, ay, 1.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_a(
        &self,
        f: Font,
        size: f32,
        pos: Pos2,
        col: Color32,
        s: &str,
        ax: f32,
        ay: f32,
        a: f32,
    ) -> f32 {
        let g = self.p.layout_no_wrap(s.to_string(), font(f, size), self.c(col, a));
        let sz = g.size();
        let at = pos2((pos.x - sz.x * ax).round(), (pos.y - sz.y * ay).round());
        let w = sz.x;
        self.p.galley(at, g, self.c(col, a));
        w
    }

    /// Like [`Self::text`] but shortened with "…" to fit `max_w`.
    #[allow(clippy::too_many_arguments)]
    pub fn text_fit(
        &self,
        f: Font,
        size: f32,
        pos: Pos2,
        col: Color32,
        s: &str,
        ax: f32,
        ay: f32,
        max_w: f32,
    ) -> f32 {
        if max_w <= 8.0 {
            return 0.0;
        }
        if self.tsize(f, size, s).x <= max_w {
            return self.text(f, size, pos, col, s, ax, ay);
        }
        let chars: Vec<char> = s.chars().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cand: String = chars[..mid].iter().collect::<String>() + "…";
            if self.tsize(f, size, &cand).x <= max_w { lo = mid } else { hi = mid - 1 }
        }
        let cut: String = chars[..lo].iter().collect::<String>().trim_end().to_string() + "…";
        self.text(f, size, pos, col, &cut, ax, ay)
    }

    pub fn temp(&self, c: f32) -> String {
        if self.fahrenheit { format!("{:.0} °F", c * 9.0 / 5.0 + 32.0) } else { format!("{c:.0} °C") }
    }

    pub fn tip(&self, r: &Response, text: impl Into<egui::WidgetText>) {
        r.clone().on_hover_text(text);
    }

    pub fn interact(&mut self, rect: Rect, id: impl Hash + std::fmt::Debug, click: bool) -> Response {
        let r = self.ui.interact(rect, Id::unique(id), if click { Sense::click() } else { Sense::hover() });
        if click && r.hovered() {
            self.hot = true;
            self.ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        r
    }

    fn arc_points(c: Pos2, r: f32, a0: f32, a1: f32, segs: usize) -> Vec<Pos2> {
        (0..=segs)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / segs as f32;
                pos2(c.x + a.cos() * r, c.y + a.sin() * r)
            })
            .collect()
    }

    /// 270° gauge with a soft glow, a gradient body and a bright head.
    pub fn ring(&self, c: Pos2, r: f32, th: f32, frac: f32, col: Color32, a: f32) {
        use std::f32::consts::PI;
        let (a0, sweep) = (PI * 0.75, PI * 1.5);
        let polar = |ang: f32| pos2(c.x + ang.cos() * r, c.y + ang.sin() * r);
        // about one segment per 5 points of arc: smooth at any size without wasting vertices
        let full_segs = ((r * sweep / 5.0) as usize).clamp(16, 64);
        self.p.add(Shape::line(
            Self::arc_points(c, r, a0, a0 + sweep, full_segs),
            Stroke::new(th, self.c(k::TRACK, a)),
        ));
        self.p.circle_filled(polar(a0), th * 0.5, self.c(k::TRACK, a));
        self.p.circle_filled(polar(a0 + sweep), th * 0.5, self.c(k::TRACK, a));
        let frac = frac.clamp(0.0, 1.0);
        if frac < 0.004 {
            return;
        }
        let a1 = a0 + sweep * frac;
        let segs = ((full_segs as f32 * frac) as usize).max(3);
        self.p.add(Shape::line(
            Self::arc_points(c, r, a0, a1, segs),
            Stroke::new(th + 7.0, self.c(col, 0.11 * a)),
        ));
        let c0 = shade(col, 0.5);
        let pieces = ((8.0 * frac) as usize).max(1);
        for kk in 0..pieces {
            let b0 = a0 + (a1 - a0) * kk as f32 / pieces as f32;
            let b1 = (a0 + (a1 - a0) * (kk + 1) as f32 / pieces as f32 + 0.015).min(a1);
            let pc = mix(c0, col, (kk + 1) as f32 / pieces as f32);
            self.p.add(Shape::line(
                Self::arc_points(c, r, b0, b1, (segs / pieces + 1).max(2)),
                Stroke::new(th, self.c(pc, a)),
            ));
        }
        self.p.circle_filled(polar(a0), th * 0.5, self.c(mix(c0, col, 1.0 / pieces as f32), a));
        let head = polar(a1);
        self.p.circle_filled(head, th * 0.5, self.c(col, a));
        self.p.circle_filled(head, th * 0.2, self.c(mix(col, k::WHITE, 0.65), a));
    }

    pub fn ring_value(&self, c: Pos2, r: f32, pct: f32, col: Color32, sub: Option<&str>, a: f32) {
        let v = format!("{pct:.0}");
        let size = r * 0.58;
        let ts = self.tsize(Font::Num, size, &v);
        let us = self.tsize(Font::Ui, size * 0.42, "%");
        let x = c.x - (ts.x + us.x) * 0.5;
        let y = c.y - ts.y * if sub.is_some() { 0.62 } else { 0.52 };
        self.text_a(Font::Num, size, pos2(x, y), k::TEXT, &v, 0.0, 0.0, a);
        self.text_a(Font::Ui, size * 0.42, pos2(x + ts.x + 1.0, y + ts.y * 0.2), k::DIM, "%", 0.0, 0.0, a);
        if let Some(s) = sub {
            self.text_a(Font::Ui, (size * 0.34).max(10.5), pos2(c.x, y + ts.y * 1.02), col, s, 0.5, 0.0, a);
        }
    }

    pub fn hbar(&self, r: Rect, frac: f32, col: Color32, extra: Option<(f32, Color32)>) {
        let rr = CornerRadius::same((r.height() * 0.5).min(255.0) as u8);
        self.p.rect_filled(r, rr, self.c(k::TRACK, 1.0));
        let fill = |f: f32, c: Color32| {
            let f = f.clamp(0.0, 1.0);
            if f > 0.001 {
                let w = r.height().max(r.width() * f);
                self.p.rect_filled(Rect::from_min_size(r.min, vec2(w, r.height())), rr, self.c(c, 1.0));
            }
        };
        if let Some((f2, c2)) = extra {
            fill(frac + f2, c2);
        }
        fill(frac, col);
    }

    /// Smoothly scrolling area graph: the view runs one sample behind real time and the newest point is
    /// interpolated between samples, so lines advance continuously at any frame rate. Returns the scale.
    #[allow(clippy::too_many_arguments)]
    pub fn graph(
        &mut self,
        id: &str,
        r: Rect,
        hist: &VecDeque<HistPoint>,
        lines: &[Line],
        max_v: f32,
        win: f64,
        auto: Option<f32>,
    ) -> f32 {
        let t_view = self.now - self.lag - 0.04;
        let mut max_v = max_v;
        if let Some(min_scale) = auto {
            let mut m = min_scale;
            for h in hist.iter().rev().take_while(|h| h.t >= t_view - win) {
                for l in lines {
                    m = m.max((l.0)(h));
                }
            }
            let p = 10f32.powf(m.log10().floor());
            let q = m / p;
            let nice = if q <= 1.0 {
                1.0
            } else if q <= 2.0 {
                2.0
            } else if q <= 5.0 {
                5.0
            } else {
                10.0
            } * p;
            max_v = self.sm(("graph-scale", id), nice, 6.0);
        }
        for g in 1..=3 {
            let y = r.max.y - r.height() * g as f32 / 4.0;
            self.p.line_segment([pos2(r.min.x, y), pos2(r.max.x, y)], Stroke::new(1.0, self.c(k::GRID, 1.0)));
        }
        self.p.line_segment(
            [pos2(r.min.x, r.max.y), pos2(r.max.x, r.max.y)],
            Stroke::new(1.0, self.c(k::BORDER, 1.0)),
        );
        let n = hist.len();
        if n < 2 || max_v <= 0.0 {
            return max_v;
        }
        let h = r.height() - 3.0;
        let pulse = 0.5 + 0.5 * (self.now as f32 * 3.0).sin();
        let clip = self.p.with_clip_rect(
            Rect::from_min_max(r.min, pos2(r.max.x + 6.0, r.max.y + 1.0)).intersect(self.p.clip_rect()),
        );
        let uv = egui::epaint::WHITE_UV;
        let y_of = |v: f32| r.max.y - (v / max_v).clamp(0.0, 1.0) * h;
        for (get, col, fill) in lines {
            let mut pts: Vec<Pos2> = Vec::with_capacity(256);
            let mut i = n - 1;
            while i > 0 && hist[i].t > t_view {
                i -= 1;
            }
            if i < n - 1 && hist[i].t <= t_view {
                let (a, b) = (&hist[i], &hist[i + 1]);
                let kk = (((t_view - a.t) / (b.t - a.t).max(1e-6)) as f32).clamp(0.0, 1.0);
                pts.push(pos2(r.max.x, y_of(get(a) + (get(b) - get(a)) * kk)));
            }
            let mut j = i as isize;
            while j >= 0 {
                let x = &hist[j as usize];
                let xx = r.max.x - ((t_view - x.t) / win) as f32 * r.width();
                // points closer than ~1.5 px add vertices but nothing visible
                if pts.last().is_none_or(|p: &Pos2| p.x - xx >= 1.5) || xx < r.min.x {
                    pts.push(pos2(xx, y_of(get(x))));
                }
                if xx < r.min.x {
                    break;
                }
                j -= 1;
            }
            if pts.len() < 2 {
                continue;
            }
            pts.reverse();
            if *fill {
                // a strip of (line point, baseline point) pairs sharing vertices between segments
                let mut mesh = Mesh::default();
                let (top, bot) = (self.c(*col, 0.30), self.c(*col, 0.0));
                mesh.reserve_vertices(pts.len() * 2);
                mesh.reserve_triangles((pts.len() - 1) * 2);
                for (n, p) in pts.iter().enumerate() {
                    mesh.vertices.push(egui::epaint::Vertex { pos: *p, uv, color: top });
                    mesh.vertices.push(egui::epaint::Vertex { pos: pos2(p.x, r.max.y), uv, color: bot });
                    if n > 0 {
                        let b = (2 * n - 2) as u32; // previous top, previous bottom, top, bottom
                        mesh.add_triangle(b, b + 2, b + 3);
                        mesh.add_triangle(b, b + 3, b + 1);
                    }
                }
                clip.add(Shape::mesh(mesh));
            }
            let hd = *pts.last().unwrap_or(&r.max);
            clip.add(Shape::line(pts, Stroke::new(1.6, self.c(*col, 0.95))));
            clip.circle_filled(hd, 5.0 + pulse * 1.5, self.c(*col, 0.13));
            clip.circle_filled(hd, 2.5, self.c(*col, 1.0));
        }
        max_v
    }

    /// Rounded pill. `ax` anchors it horizontally (1 = `p` is its right edge).
    #[allow(clippy::too_many_arguments)]
    pub fn chip(
        &mut self,
        id: &str,
        p: Pos2,
        icon: Option<&str>,
        label: &str,
        col: Color32,
        clickable: bool,
        ax: f32,
        size: f32,
    ) -> (Response, f32) {
        let is = icon.map(|i| self.tsize(Font::Ui, size + 1.0, i)).unwrap_or(Vec2::ZERO);
        let ls = self.tsize(Font::Ui, size, label);
        let (pad, h) = (10.0, size + 13.0);
        let w = pad * 2.0 + ls.x + if icon.is_some() { is.x + 6.0 } else { 0.0 };
        let r = Rect::from_min_size(pos2(p.x - w * ax, p.y), vec2(w, h));
        let resp = self.interact(r, ("chip", id), clickable);
        let hv = self.sm(("chip-h", id), if resp.hovered() && clickable { 1.0 } else { 0.0 }, 12.0);
        let rr = CornerRadius::same((h * 0.5) as u8);
        self.p.rect_filled(r, rr, self.c(col, 0.09 + 0.10 * hv));
        self.p.rect_stroke(r, rr, Stroke::new(1.0, self.c(col, 0.22 + 0.35 * hv)), StrokeKind::Inside);
        let mut x = r.min.x + pad;
        let cy = r.center().y;
        if let Some(i) = icon {
            self.text(Font::Ui, size + 1.0, pos2(x, cy), col, i, 0.0, 0.5);
            x += is.x + 6.0;
        }
        self.text(Font::Ui, size, pos2(x, cy), mix(col, k::TEXT, 0.45), label, 0.0, 0.5);
        (resp, w)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn icon_btn(&mut self, id: &str, c: Pos2, r: f32, icon: &str, tip: &str, on: bool, a: f32) -> bool {
        let rect = Rect::from_center_size(c, Vec2::splat(r * 2.0));
        let resp = self.interact(rect, ("ibtn", id), true);
        let h = self.sm(("ibtn-h", id), if resp.hovered() { 1.0 } else { 0.0 }, 14.0);
        let base = if on { k::CPU_P } else { k::TEXT };
        self.p.circle_filled(c, r, self.c(base, (0.04 + 0.10 * h + if on { 0.10 } else { 0.0 }) * a));
        let ic = if on { k::CPU_P } else { mix(k::DIM, k::TEXT, h) };
        self.text_a(Font::Ui, 15.0, c, ic, icon, 0.5, 0.5, a);
        if !tip.is_empty() {
            self.tip(&resp, tip);
        }
        resp.clicked()
    }

    pub fn legend(&self, x: &mut f32, y: f32, c: Color32, label: &str, value: &str) {
        self.p.circle_filled(pos2(*x + 4.0, y), 3.5, self.c(c, 1.0));
        *x += 13.0;
        *x += self.text(Font::Ui, 12.5, pos2(*x, y), k::DIM, label, 0.0, 0.5) + 6.0;
        *x += self.text(Font::Num, 12.5, pos2(*x, y), k::TEXT, value, 0.0, 0.5) + 16.0;
    }

    /// Card frame with a staggered fade/slide-in at start-up and a soft border highlight on hover.
    #[allow(clippy::too_many_arguments)]
    pub fn card(
        &mut self,
        id: &str,
        r: Rect,
        order: usize,
        accent: Color32,
        icon: &str,
        title: &str,
        sub: &str,
        reserve: f32,
    ) -> CardOut {
        let t = ease_out(((self.now - self.start - order as f64 * 0.06) / 0.5) as f32);
        let r = r.translate(vec2(0.0, (1.0 - t) * 16.0));
        self.alpha = t;
        let hov = self.ui.rect_contains_pointer(r);
        let h = self.sm(("card-h", id), if hov { 1.0 } else { 0.0 }, 9.0);
        let rr = CornerRadius::same(14);
        self.p.rect_filled(r, rr, self.c(k::CARD, 1.0));
        self.p.rect_stroke(
            r,
            rr,
            Stroke::new(1.0, self.c(mix(k::BORDER, k::BORDER_HI, h), 1.0)),
            StrokeKind::Inside,
        );
        let mut x = r.min.x + 16.0;
        let y = r.min.y + 21.0;
        x += self.text(Font::Ui, 15.0, pos2(x, y), accent, icon, 0.0, 0.5) + 8.0;
        x += self.text(Font::Title, 14.5, pos2(x, y), k::TEXT, title, 0.0, 0.5) + 9.0;
        if !sub.is_empty() {
            self.text_fit(Font::Ui, 12.5, pos2(x, y), k::DIM, sub, 0.0, 0.5, r.max.x - 14.0 - reserve - x);
        }
        CardOut {
            outer: r,
            body: Rect::from_min_max(
                pos2(r.min.x + 16.0, r.min.y + 42.0),
                pos2(r.max.x - 16.0, r.max.y - 14.0),
            ),
        }
    }
}

pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// MiB/s -> text
pub fn rate(mbs: f32) -> String {
    if mbs < 1.0 {
        format!("{:.0} KB/s", mbs * 1024.0)
    } else if mbs < 1000.0 {
        format!("{:.*} MB/s", if mbs < 10.0 { 1 } else { 0 }, mbs)
    } else {
        format!("{:.2} GB/s", mbs / 1024.0)
    }
}

pub fn size_mb(mb: f32) -> String {
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{mb:.0} MB") }
}

pub fn gb(v: f32) -> String {
    if v >= 1000.0 {
        format!("{:.1} TB", v / 1024.0)
    } else if v >= 10.0 {
        format!("{v:.0} GB")
    } else {
        format!("{v:.1} GB")
    }
}

pub fn uptime(s: f64) -> String {
    let m = (s / 60.0) as u64;
    let (h, d) = (m / 60, m / 1440);
    if d > 0 {
        format!("{d}d {}h", h % 24)
    } else if h > 0 {
        format!("{h}h {}m", m % 60)
    } else {
        format!("{m}m")
    }
}

pub fn hours(h: f32) -> String {
    let m = (h * 60.0).round() as u32;
    if m >= 60 { format!("{}h {:02}m", m / 60, m % 60) } else { format!("{m} min") }
}
