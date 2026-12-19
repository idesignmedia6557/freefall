//! The drop (the companion's body) and the microphone wave, drawn with
//! cairo after the Mac app's BuddyViews.swift: a circle (r 9, centre 16,16
//! in a 28 pt box) with a tangent point at (3, 3), its gradient, highlight,
//! white rim, state glyph, voice rings, thinking shimmer and done burst.

use std::f64::consts::PI;

use gtk::cairo::{Context, LinearGradient, RadialGradient};

use crate::theme::{Palette, Rgb};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Error,
    Done,
}

impl State {
    /// The brain's status words.
    pub fn from_label(label: &str) -> State {
        match label {
            "Listening" => State::Listening,
            "Thinking" => State::Thinking,
            "Working" => State::Working,
            "Paused" => State::Paused,
            "Waiting for you" => State::Waiting,
            _ => State::Idle,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            State::Idle => "",
            State::Listening => "Listening",
            State::Thinking => "Thinking",
            State::Working => "Working",
            State::Waiting => "Waiting for you",
            State::Paused => "Paused",
            State::Error => "Error",
            State::Done => "Done",
        }
    }

    pub fn dot(self, p: &Palette) -> Rgb {
        match self {
            State::Waiting | State::Paused => p.hold,
            State::Error => p.cutaway,
            State::Done => p.landed,
            _ => p.canopy,
        }
    }

    fn body(self, p: &Palette) -> [(Rgb, f64); 3] {
        match self {
            State::Waiting | State::Paused => [(p.hold, 0.85), (p.hold, 1.0), (p.hold_deep, 1.0)],
            State::Error => [(p.cutaway, 0.85), (p.cutaway, 1.0), (p.cutaway, 1.0)],
            _ => [(p.canopy_hi, 1.0), (p.canopy, 1.0), (p.canopy_deep, 1.0)],
        }
    }
}

fn set(cr: &Context, (r, g, b, a): (f64, f64, f64, f64)) {
    cr.set_source_rgba(r, g, b, a);
}

/// The drop's outline in the 28-unit box.
fn drop_path(cr: &Context) {
    cr.new_path();
    cr.move_to(3.0, 3.0);
    cr.line_to(18.43, 7.34);
    let a0 = (7.34f64 - 16.0).atan2(18.43 - 16.0);
    let a1 = (18.43f64 - 16.0).atan2(7.34 - 16.0);
    cr.arc(16.0, 16.0, 9.0, a0, a1);
    cr.close_path();
}

/// What one frame of the drop needs.
pub struct DropFrame {
    pub state: State,
    /// Seconds since start, for breath and shimmer.
    pub time: f64,
    /// Smoothed microphone loudness, 0 to 1.
    pub mic: f64,
    /// Seconds since the done burst began.
    pub burst: Option<f64>,
    /// The pointer is over the drop.
    pub hover: bool,
}

/// Draw the drop centred in a `w` x `h` area, `size` units wide.
pub fn draw_drop(cr: &Context, w: f64, h: f64, size: f64, f: &DropFrame, p: &Palette) {
    let k = size / 28.0;
    let breath = if f.state == State::Idle || f.state == State::Listening {
        0.5 - 0.5 * (2.0 * PI * f.time / 3.6).cos()
    } else {
        0.0
    };
    let _ = cr.save();
    // Centre (16, 16) of the drop at the area's centre.
    cr.translate(w / 2.0 - 16.0 * k, h / 2.0 - 16.0 * k - 1.5 * breath * k);
    cr.scale(k, k);
    let grow = 1.0 + 0.035 * breath + if f.hover { 0.06 } else { 0.0 };
    cr.translate(16.0, 16.0);
    cr.scale(grow, grow);
    cr.translate(-16.0, -16.0);

    // Voice rings.
    if f.state == State::Listening {
        let lv = f.mic.clamp(0.0, 1.0);
        cr.set_line_width(1.6);
        set(cr, p.canopy.rgba(0.55));
        cr.new_path();
        cr.arc(16.0, 16.0, 11.0 * (1.0 + lv * 0.9), 0.0, 2.0 * PI);
        let _ = cr.stroke();
        cr.set_line_width(1.2);
        set(cr, p.canopy.rgba(0.22));
        cr.new_path();
        cr.arc(16.0, 16.0, 11.0 * (1.3 + lv * 1.3), 0.0, 2.0 * PI);
        let _ = cr.stroke();
    }
    if let Some(b) = f.burst.filter(|b| *b < 0.6) {
        cr.set_line_width(2.0);
        set(cr, p.landed.rgba(0.5 * (1.0 - b / 0.6)));
        cr.new_path();
        cr.arc(16.0, 16.0, 11.0 * (0.6 + 1.6 * (b / 0.6)), 0.0, 2.0 * PI);
        let _ = cr.stroke();
    }

    // Glow under the body.
    let (glow, radius, dy) = match f.state {
        State::Waiting | State::Paused => (p.hold.rgba(0.45), 7.0, 4.0),
        State::Error => (p.cutaway.rgba(0.40), 6.0, 4.0),
        State::Working => (p.canopy.rgba(0.55), 10.0, 6.0),
        _ => (p.canopy.rgba(0.40), 6.0, 4.0),
    };
    let g = RadialGradient::new(16.0, 16.0 + dy * 0.5, 4.0, 16.0, 16.0 + dy * 0.5, 9.0 + radius);
    g.add_color_stop_rgba(0.0, glow.0, glow.1, glow.2, glow.3);
    g.add_color_stop_rgba(1.0, glow.0, glow.1, glow.2, 0.0);
    let _ = cr.set_source(&g);
    cr.new_path();
    cr.arc(16.0, 16.0 + dy * 0.5, 9.0 + radius, 0.0, 2.0 * PI);
    let _ = cr.fill();

    // Body: gradient top-left to bottom-right.
    let stops = f.state.body(p);
    let body = LinearGradient::new(3.0, 3.0, 25.0, 25.0);
    for (i, (c, a)) in stops.iter().enumerate() {
        let (r, g, b, a) = c.rgba(*a);
        body.add_color_stop_rgba(i as f64 / 2.0, r, g, b, a);
    }
    drop_path(cr);
    let _ = cr.set_source(&body);
    let _ = cr.fill_preserve();

    // Thinking: a light band sweeping at 115 degrees every 1.1 s.
    if f.state == State::Thinking {
        let _ = cr.save();
        cr.clip_preserve();
        let phase = (f.time % 1.1) / 1.1;
        let x = -24.0 + 48.0 * phase;
        cr.translate(14.0 + x, 14.0);
        cr.rotate(25f64.to_radians());
        let band = LinearGradient::new(-7.0, 0.0, 7.0, 0.0);
        band.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.0);
        band.add_color_stop_rgba(0.4, 1.0, 1.0, 1.0, 0.8);
        let (r, g, b, _) = p.sky.rgba(1.0);
        band.add_color_stop_rgba(0.7, r, g, b, 0.5);
        band.add_color_stop_rgba(1.0, r, g, b, 0.0);
        let _ = cr.set_source(&band);
        cr.rectangle(-7.0, -24.0, 14.0, 48.0);
        let _ = cr.fill();
        let _ = cr.restore();
    }
    cr.new_path();

    // Highlight.
    let _ = cr.save();
    cr.translate(12.5, 12.5);
    cr.rotate(-PI / 4.0);
    cr.scale(4.5, 3.0);
    cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * PI);
    let _ = cr.restore();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
    let _ = cr.fill();

    // White rim.
    drop_path(cr);
    cr.set_line_width(1.6);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    let _ = cr.stroke();

    // Glyph.
    cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
    match f.state {
        State::Paused | State::Waiting => {
            rounded(cr, 13.7, 12.5, 2.2, 7.0, 0.8);
            rounded(cr, 16.1, 12.5, 2.2, 7.0, 0.8);
            let _ = cr.fill();
        }
        State::Error => {
            rounded(cr, 15.1, 11.2, 1.8, 6.0, 0.9);
            cr.new_sub_path();
            cr.arc(16.0, 19.6, 1.05, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        State::Done => {
            cr.set_line_width(1.8);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.move_to(13.0, 16.2);
            cr.line_to(15.2, 18.4);
            cr.line_to(19.2, 13.6);
            let _ = cr.stroke();
        }
        _ => {}
    }
    let _ = cr.restore();
}

fn rounded(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// The state dot; it pulses while listening.
pub fn draw_dot(cr: &Context, w: f64, h: f64, state: State, time: f64, p: &Palette) {
    let a = if state == State::Listening {
        0.55 + 0.45 * (2.0 * PI * time / 1.2).cos()
    } else {
        1.0
    };
    set(cr, state.dot(p).rgba(a));
    cr.arc(w / 2.0, h / 2.0, 3.0, 0.0, 2.0 * PI);
    let _ = cr.fill();
}

/// The microphone wave: rounded bars from the most recent loudness values
/// (newest on the right), mirrored around the middle line.
pub fn draw_wave(cr: &Context, w: f64, h: f64, levels: &[f32], time: f64, p: &Palette) {
    const BARS: usize = 9;
    let gap = 2.0;
    let bar = ((w - gap * (BARS as f64 - 1.0)) / BARS as f64).max(1.5);
    let mid = h / 2.0;
    set(cr, p.canopy.rgba(1.0));
    for i in 0..BARS {
        let from_end = BARS - 1 - i;
        let v = levels.iter().rev().nth(from_end * 2).copied().unwrap_or(0.0) as f64;
        // A small idle ripple so the wave reads as live at silence.
        let ripple = 0.08 + 0.05 * (time * 5.0 + i as f64 * 0.8).sin().abs();
        let amp = (ripple + v * 0.92).min(1.0);
        let bh = (amp * h).max(bar);
        let x = i as f64 * (bar + gap);
        rounded(cr, x, mid - bh / 2.0, bar, bh, bar / 2.0);
    }
    let _ = cr.fill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_map_like_the_mac_app() {
        assert_eq!(State::from_label("Thinking"), State::Thinking);
        assert_eq!(State::from_label("Waiting for you"), State::Waiting);
        assert_eq!(State::from_label("anything"), State::Idle);
        assert_eq!(State::Listening.word(), "Listening");
    }

    #[test]
    fn every_state_draws() {
        let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 76, 76).unwrap();
        let cr = Context::new(&surface).unwrap();
        for state in [
            State::Idle,
            State::Listening,
            State::Thinking,
            State::Working,
            State::Waiting,
            State::Paused,
            State::Error,
            State::Done,
        ] {
            let f = DropFrame {
                state,
                time: 0.7,
                mic: 0.5,
                burst: Some(0.2),
                hover: false,
            };
            draw_drop(&cr, 76.0, 76.0, 44.0, &f, &crate::theme::DARK);
            draw_dot(&cr, 6.0, 6.0, state, 0.3, &crate::theme::LIGHT);
        }
        draw_wave(&cr, 40.0, 14.0, &[0.1, 0.9, 0.4], 1.0, &crate::theme::DARK);
        assert_eq!(cr.status(), Ok(()));
    }
}
