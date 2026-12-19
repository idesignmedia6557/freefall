//! Freefall's design tokens (the Mac app's Theme.swift), light and dark,
//! and the stylesheet built from them.

#[derive(Clone, Copy)]
pub struct Rgb(pub u32);

impl Rgb {
    pub fn rgba(self, a: f64) -> (f64, f64, f64, f64) {
        let c = self.0;
        (
            ((c >> 16) & 0xFF) as f64 / 255.0,
            ((c >> 8) & 0xFF) as f64 / 255.0,
            (c & 0xFF) as f64 / 255.0,
            a,
        )
    }
    fn css(self) -> String {
        format!("#{:06X}", self.0)
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub canopy: Rgb,
    pub canopy_hi: Rgb,
    pub canopy_deep: Rgb,
    pub sky: Rgb,
    pub hold: Rgb,
    pub hold_deep: Rgb,
    pub cutaway: Rgb,
    pub landed: Rgb,
    pub ink: Rgb,
    pub ink2: Rgb,
    pub ink3: Rgb,
    pub surface: Rgb,
    pub sunken: Rgb,
    /// The floating surfaces' tint and its opacity (no blur behind it).
    pub tint: Rgb,
    pub tint_a: f64,
    /// Hairline: ink at this opacity.
    pub hair: Rgb,
    pub hair_a: f64,
    pub soft_a: f64,
}

pub const LIGHT: Palette = Palette {
    canopy: Rgb(0xFF6233),
    canopy_hi: Rgb(0xFF8F61),
    canopy_deep: Rgb(0xE34A1C),
    sky: Rgb(0x5E9BFF),
    hold: Rgb(0xF2A600),
    hold_deep: Rgb(0xD48A00),
    cutaway: Rgb(0xE3365A),
    landed: Rgb(0x1FA971),
    ink: Rgb(0x15171C),
    ink2: Rgb(0x5A606C),
    ink3: Rgb(0x8C919C),
    surface: Rgb(0xFFFFFF),
    sunken: Rgb(0xF2F3F5),
    tint: Rgb(0xFFFFFF),
    tint_a: 1.0,
    hair: Rgb(0x15171C),
    hair_a: 0.10,
    soft_a: 0.12,
};

pub const DARK: Palette = Palette {
    canopy: Rgb(0xFF7246),
    canopy_hi: Rgb(0xFF9C73),
    canopy_deep: Rgb(0xF0582B),
    sky: Rgb(0x7EAFFF),
    hold: Rgb(0xFFBB2E),
    hold_deep: Rgb(0xE8A010),
    cutaway: Rgb(0xFF5577),
    landed: Rgb(0x38C98B),
    ink: Rgb(0xF3F4F7),
    ink2: Rgb(0xA4A9B5),
    ink3: Rgb(0x6D7380),
    surface: Rgb(0x1D1F26),
    sunken: Rgb(0x15171C),
    tint: Rgb(0x1E2028),
    tint_a: 1.0,
    hair: Rgb(0xFFFFFF),
    hair_a: 0.09,
    soft_a: 0.16,
};

/// Dark unless the desktop asks for light (GTK's preference or the
/// `color-scheme` setting); `FREEFALL_THEME=light|dark` decides first.
pub fn pick() -> Palette {
    match std::env::var("FREEFALL_THEME").as_deref() {
        Ok("light") => return LIGHT,
        Ok("dark") => return DARK,
        _ => {}
    }
    let scheme = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    if scheme.contains("light") { LIGHT } else { DARK }
}

fn rgba(c: Rgb, a: f64) -> String {
    let (r, g, b, _) = c.rgba(1.0);
    format!(
        "rgba({},{},{},{a})",
        (r * 255.0) as u8,
        (g * 255.0) as u8,
        (b * 255.0) as u8
    )
}

/// The stylesheet: the Mac app's radii, type sizes and surfaces.
pub fn css(p: &Palette) -> String {
    let tint = rgba(p.tint, p.tint_a);
    let hair = rgba(p.hair, p.hair_a);
    let hair_strong = rgba(p.hair, p.hair_a + 0.07);
    let soft = rgba(p.canopy, p.soft_a);
    let ink_07 = rgba(p.ink, 0.07);
    let ink_10 = rgba(p.ink, 0.10);
    let ink_14 = rgba(p.ink, 0.14);
    let shadow = "0 6px 18px rgba(0,0,0,0.16), 0 1px 2px rgba(0,0,0,0.10)";
    format!(
        r#"
@define-color ff_canopy {canopy};
@define-color ff_ink {ink};
@define-color ff_ink2 {ink2};
@define-color ff_ink3 {ink3};
window.freefall, window.freefall > widget, window.freefall .root {{ background: transparent; box-shadow: none; }}
.ff * {{ font-family: "Inter", "SF Pro Text", "Cantarell", sans-serif; }}
.pill {{ background: {tint}; border: 0.5px solid {hair}; border-radius: 13px; min-height: 26px; padding: 0 4px 0 10px; box-shadow: {shadow}; }}
.pill .word {{ color: {ink}; font-size: 12px; font-weight: 600; }}
.pill .mic {{ color: {canopy}; -gtk-icon-size: 12px; }}
button.stop {{ min-width: 18px; min-height: 18px; padding: 0; margin: 0; border-radius: 9px; background: {ink_10}; border: none; box-shadow: none; }}
button.stop:hover {{ background: {ink_14}; }}
.stop .square {{ background: {ink}; border-radius: 1.5px; min-width: 7px; min-height: 7px; }}
.bubble {{ background: {tint}; border: 0.5px solid {hair}; border-radius: 14px; padding: 9px 12px; color: {ink}; font-size: 13.5px; font-weight: 500; box-shadow: {shadow}; }}
.bubble.transcript {{ color: {ink2}; }}
.panel {{ background: {tint}; border: 0.5px solid {hair}; border-radius: 14px; padding: 14px; box-shadow: {shadow}; }}
.panel .title {{ color: {ink}; font-size: 13px; font-weight: 600; }}
.caption {{ color: {ink2}; font-size: 11px; font-weight: 500; }}
.callout {{ color: {ink2}; font-size: 12px; }}
.section {{ color: {ink3}; font-size: 11px; font-weight: 600; }}
.label {{ color: {ink}; font-size: 12px; font-weight: 600; }}
.ff entry, .ff passwordentry {{ background: {sunken}; color: {ink}; border-radius: 8px; border: 0.5px solid {hair_strong}; min-height: 32px; padding: 0 10px; box-shadow: none; outline: none; font-size: 13px; caret-color: {canopy}; }}
.ff entry:focus-within, .ff passwordentry:focus-within {{ border-color: {canopy}; box-shadow: 0 0 0 3px {soft}; }}
.ff entry placeholder, .ff entry > text > placeholder {{ color: {ink3}; }}
button.send {{ background: {canopy}; color: #FFFFFF; border-radius: 8px; min-width: 32px; min-height: 32px; padding: 0; border: none; box-shadow: none; }}
button.send:disabled {{ background: {ink_10}; color: {ink3}; }}
button.icon {{ background: none; border: none; box-shadow: none; color: {ink2}; min-width: 24px; min-height: 24px; padding: 0; border-radius: 6px; }}
button.icon:hover {{ background: {ink_07}; color: {ink}; }}
button.fflink {{ background: none; border: none; box-shadow: none; color: {ink2}; font-size: 12px; font-weight: 500; padding: 2px 6px; min-height: 0; }}
button.fflink:hover {{ color: {ink}; }}
button.primary {{ background: {canopy}; color: #FFFFFF; border-radius: 7px; border: none; box-shadow: none; font-size: 12px; font-weight: 600; padding: 4px 12px; min-height: 24px; }}
button.secondary {{ background: {ink_07}; color: {ink}; border-radius: 7px; border: none; box-shadow: none; font-size: 12px; font-weight: 600; padding: 4px 12px; min-height: 24px; }}
button.secondary:hover {{ background: {ink_14}; }}
button.segment {{ background: none; color: {ink2}; border-radius: 7px; border: none; box-shadow: none; font-size: 12px; font-weight: 600; padding: 4px 10px; min-height: 24px; }}
button.segment.on {{ background: {surface}; color: {ink}; box-shadow: 0 1px 2px rgba(0,0,0,0.18); }}
.segments {{ background: {sunken}; border-radius: 9px; padding: 2px; border: 0.5px solid {hair}; }}
.ff switch {{ background: {ink_14}; border: none; border-radius: 11px; min-height: 22px; min-width: 38px; }}
.ff switch:checked {{ background: {canopy}; }}
.ff switch slider {{ background: #FFFFFF; border-radius: 9px; min-width: 18px; min-height: 18px; margin: 2px; box-shadow: 0 1px 2px rgba(0,0,0,0.25); border: none; }}
.row {{ background: {sunken}; border-radius: 10px; padding: 8px 10px; }}
.consent {{ background: {soft}; border-radius: 10px; padding: 10px; }}
.consent label {{ color: {ink}; font-size: 12px; }}
.msg-you {{ background: {soft}; color: {ink}; border-radius: 10px; padding: 6px 10px; font-size: 13px; }}
.msg-ff {{ background: {sunken}; color: {ink}; border-radius: 10px; padding: 6px 10px; font-size: 13px; }}
.msg-step {{ color: {ink2}; font-size: 11px; font-family: monospace; }}
.msg-err {{ color: {cutaway}; font-size: 12px; }}
.msg-note {{ color: {ink3}; font-size: 11px; }}
.hairline {{ background: {hair}; min-height: 1px; }}
.ff scrollbar {{ background: transparent; }}
window.settings {{ background: {surface}; }}
window.settings .card {{ background: {sunken}; border-radius: 12px; padding: 12px; border: 0.5px solid {hair}; }}
window.settings .heading {{ color: {ink}; font-size: 15px; font-weight: 600; }}
.ok {{ color: {landed}; font-size: 11px; font-weight: 600; }}
.error {{ color: {cutaway}; font-size: 12px; }}
"#,
        canopy = p.canopy.css(),
        ink = p.ink.css(),
        ink2 = p.ink2.css(),
        ink3 = p.ink3.css(),
        surface = p.surface.css(),
        sunken = p.sunken.css(),
        cutaway = p.cutaway.css(),
        landed = p.landed.css(),
    )
}
