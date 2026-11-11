//! Terminal palette. One accent, three status colours (ok / warn / err), dim text for meta, and
//! tinted backgrounds for selection and diffs. Pure: the global theme is chosen once at start-up
//! (`--theme`, `OROCHI_TUI_THEME`, config `tui_theme`, then `COLORFGBG`), everything else asks
//! [`theme()`]. `NO_COLOR` (or `--theme mono`) drops colour entirely and uses bold / dim /
//! reverse only.

use ratatui::style::{Color, Modifier, Style};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
    /// No colour at all (`NO_COLOR`).
    Mono,
}

/// What the user asked for; `Auto` is resolved from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pref {
    Auto,
    Dark,
    Light,
    Mono,
}

impl Pref {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Pref::Auto),
            "dark" => Some(Pref::Dark),
            "light" => Some(Pref::Light),
            "mono" | "none" | "no-color" => Some(Pref::Mono),
            _ => None,
        }
    }
}

/// `COLORFGBG` is `fg;bg` (or `fg;default;bg`); a background of 0-6 or 8 is dark, 7 and 9-15
/// light. `None` when it is unset or unparseable.
pub fn mode_from_colorfgbg(v: &str) -> Option<Mode> {
    let bg: u8 = v.rsplit(';').next()?.trim().parse().ok()?;
    Some(if matches!(bg, 7 | 9..=15) {
        Mode::Light
    } else {
        Mode::Dark
    })
}

/// Resolve a preference against the environment. `no_color` wins over everything but an
/// explicit `dark` / `light` (a user who passes `--theme dark` wants colour).
pub fn resolve_mode(pref: Pref, colorfgbg: Option<&str>, no_color: bool) -> Mode {
    match pref {
        Pref::Dark => Mode::Dark,
        Pref::Light => Mode::Light,
        Pref::Mono => Mode::Mono,
        Pref::Auto if no_color => Mode::Mono,
        Pref::Auto => colorfgbg
            .and_then(mode_from_colorfgbg)
            .unwrap_or(Mode::Dark),
    }
}

/// Mode from the process environment.
pub fn mode_from_env(pref: Pref) -> Mode {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    resolve_mode(pref, std::env::var("COLORFGBG").ok().as_deref(), no_color)
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub mode: Mode,
    /// Primary text: the terminal's own foreground.
    pub text: Style,
    /// Meta text (repo, branch, age).
    pub dim: Style,
    /// Hints, separators, line numbers: quieter than `dim`.
    pub faint: Style,
    pub accent: Style,
    pub ok: Style,
    pub warn: Style,
    pub err: Style,
    /// Merged / subagent purple.
    pub violet: Style,
    /// Full-width bar behind the selected row of the focused pane.
    pub sel: Style,
    /// Same bar in a pane that is not focused.
    pub sel_dim: Style,
    pub add: Style,
    pub del: Style,
    pub hunk: Style,
    /// Overlay surface and the dimmed backdrop behind it.
    pub surface: Style,
    pub scrim: Style,
    /// Background of the drop shadow under an overlay.
    pub shadow: Style,
    /// Top / status bars.
    pub bar: Style,
}

impl Theme {
    pub fn new(mode: Mode) -> Self {
        match mode {
            Mode::Dark => Self::palette(
                mode,
                Palette {
                    dim: (150, 156, 170),
                    faint: (98, 104, 118),
                    accent: (122, 162, 255),
                    ok: (126, 207, 150),
                    warn: (229, 180, 90),
                    err: (240, 128, 120),
                    violet: (188, 150, 240),
                    sel: (38, 44, 60),
                    sel_dim: (30, 34, 44),
                    add_bg: (20, 46, 32),
                    del_bg: (58, 28, 30),
                    add_fg: (150, 220, 170),
                    del_fg: (240, 160, 154),
                    surface: (28, 31, 40),
                    scrim: (84, 88, 100),
                    shadow: (10, 11, 15),
                    bar: (24, 27, 35),
                },
            ),
            Mode::Light => Self::palette(
                mode,
                Palette {
                    dim: (84, 90, 104),
                    faint: (128, 134, 148),
                    accent: (43, 75, 207),
                    ok: (20, 106, 58),
                    warn: (138, 82, 6),
                    err: (179, 38, 30),
                    violet: (107, 63, 196),
                    sel: (226, 232, 251),
                    sel_dim: (236, 238, 244),
                    add_bg: (222, 242, 230),
                    del_bg: (251, 230, 228),
                    add_fg: (20, 100, 56),
                    del_fg: (160, 36, 30),
                    surface: (255, 255, 255),
                    scrim: (170, 174, 186),
                    shadow: (196, 200, 210),
                    bar: (236, 238, 242),
                },
            ),
            Mode::Mono => {
                let plain = Style::new();
                let bold = Style::new().add_modifier(Modifier::BOLD);
                let dim = Style::new().add_modifier(Modifier::DIM);
                Theme {
                    mode,
                    text: plain,
                    dim,
                    faint: dim,
                    accent: bold,
                    ok: plain,
                    warn: bold,
                    err: bold.add_modifier(Modifier::UNDERLINED),
                    violet: plain,
                    sel: Style::new().add_modifier(Modifier::REVERSED),
                    sel_dim: plain,
                    add: plain,
                    del: plain,
                    hunk: dim,
                    surface: plain,
                    scrim: dim,
                    shadow: plain,
                    bar: plain,
                }
            }
        }
    }

    fn palette(mode: Mode, p: Palette) -> Self {
        let fg = |c: (u8, u8, u8)| Style::new().fg(rgb(c));
        let bg = |c: (u8, u8, u8)| Style::new().bg(rgb(c));
        Theme {
            mode,
            text: Style::new(),
            dim: fg(p.dim),
            faint: fg(p.faint),
            accent: fg(p.accent),
            ok: fg(p.ok),
            warn: fg(p.warn),
            err: fg(p.err),
            violet: fg(p.violet),
            sel: bg(p.sel),
            sel_dim: bg(p.sel_dim),
            add: fg(p.add_fg).bg(rgb(p.add_bg)),
            del: fg(p.del_fg).bg(rgb(p.del_bg)),
            hunk: fg(p.faint),
            surface: bg(p.surface),
            scrim: fg(p.scrim),
            shadow: bg(p.shadow),
            bar: bg(p.bar),
        }
    }

    pub fn bold(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }

    pub fn is_mono(&self) -> bool {
        self.mode == Mode::Mono
    }
}

struct Palette {
    dim: (u8, u8, u8),
    faint: (u8, u8, u8),
    accent: (u8, u8, u8),
    ok: (u8, u8, u8),
    warn: (u8, u8, u8),
    err: (u8, u8, u8),
    violet: (u8, u8, u8),
    sel: (u8, u8, u8),
    sel_dim: (u8, u8, u8),
    add_bg: (u8, u8, u8),
    del_bg: (u8, u8, u8),
    add_fg: (u8, u8, u8),
    del_fg: (u8, u8, u8),
    surface: (u8, u8, u8),
    scrim: (u8, u8, u8),
    shadow: (u8, u8, u8),
    bar: (u8, u8, u8),
}

fn truecolor() -> bool {
    static TC: OnceLock<bool> = OnceLock::new();
    *TC.get_or_init(|| {
        std::env::var("COLORTERM")
            .map(|v| v == "truecolor" || v == "24bit")
            .unwrap_or(false)
            // tmux and most modern terminals accept 24-bit even without COLORTERM; Apple's
            // Terminal.app is the notable exception.
            || std::env::var("TERM_PROGRAM").is_ok_and(|p| p != "Apple_Terminal")
    })
}

/// 24-bit colour where the terminal does it, else the nearest xterm-256 entry.
pub fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    if truecolor() {
        Color::Rgb(r, g, b)
    } else {
        Color::Indexed(nearest_256(r, g, b))
    }
}

/// Nearest entry of the xterm 6x6x6 colour cube / grey ramp.
pub fn nearest_256(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| -> u8 {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            ((v as u16 - 35) / 40) as u8
        }
    };
    let (ri, gi, bi) = (level(r), level(g), level(b));
    let cube = 16 + 36 * ri + 6 * gi + bi;
    let cv = |i: u8| -> i32 {
        if i == 0 {
            0
        } else {
            55 + 40 * i as i32
        }
    };
    let dist = |a: (i32, i32, i32), b: (i32, i32, i32)| {
        (a.0 - b.0).pow(2) + (a.1 - b.1).pow(2) + (a.2 - b.2).pow(2)
    };
    let want = (r as i32, g as i32, b as i32);
    let cube_d = dist(want, (cv(ri), cv(gi), cv(bi)));
    // Grey ramp 232..=255: 8 + 10 * i.
    let avg = (r as i32 + g as i32 + b as i32) / 3;
    let gi2 = ((avg - 8 + 5) / 10).clamp(0, 23);
    let gv = 8 + 10 * gi2;
    let grey_d = dist(want, (gv, gv, gv));
    if grey_d < cube_d {
        232 + gi2 as u8
    } else {
        cube
    }
}

static THEME: OnceLock<Theme> = OnceLock::new();

/// Choose the process-wide theme. Only the first call has an effect; returns the one in force.
pub fn init(mode: Mode) -> &'static Theme {
    THEME.get_or_init(|| Theme::new(mode))
}

/// The theme in force (dark unless [`init`] ran).
pub fn theme() -> &'static Theme {
    THEME.get_or_init(|| Theme::new(Mode::Dark))
}

/// A spinner frame for tick `n` (100 ms per tick): braille dots.
pub fn spinner(n: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(n % FRAMES.len() as u64) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_preferences() {
        assert_eq!(Pref::parse("Dark"), Some(Pref::Dark));
        assert_eq!(Pref::parse(" light "), Some(Pref::Light));
        assert_eq!(Pref::parse("auto"), Some(Pref::Auto));
        assert_eq!(Pref::parse("mono"), Some(Pref::Mono));
        assert_eq!(Pref::parse("purple"), None);
    }

    #[test]
    fn colorfgbg_decides_light_or_dark() {
        assert_eq!(mode_from_colorfgbg("15;0"), Some(Mode::Dark));
        assert_eq!(mode_from_colorfgbg("0;15"), Some(Mode::Light));
        assert_eq!(mode_from_colorfgbg("0;default;15"), Some(Mode::Light));
        assert_eq!(mode_from_colorfgbg("12;8"), Some(Mode::Dark));
        assert_eq!(mode_from_colorfgbg("nonsense"), None);
    }

    #[test]
    fn resolution_order() {
        // Explicit choices beat the environment.
        assert_eq!(resolve_mode(Pref::Light, Some("15;0"), true), Mode::Light);
        assert_eq!(resolve_mode(Pref::Dark, Some("0;15"), false), Mode::Dark);
        assert_eq!(resolve_mode(Pref::Mono, None, false), Mode::Mono);
        // auto: NO_COLOR, then COLORFGBG, then dark.
        assert_eq!(resolve_mode(Pref::Auto, Some("0;15"), true), Mode::Mono);
        assert_eq!(resolve_mode(Pref::Auto, Some("0;15"), false), Mode::Light);
        assert_eq!(resolve_mode(Pref::Auto, None, false), Mode::Dark);
    }

    #[test]
    fn mono_has_no_colour_at_all() {
        let t = Theme::new(Mode::Mono);
        for s in [
            t.text, t.dim, t.faint, t.accent, t.ok, t.warn, t.err, t.violet, t.sel, t.sel_dim,
            t.add, t.del, t.hunk, t.surface, t.scrim, t.shadow, t.bar,
        ] {
            assert_eq!((s.fg, s.bg), (None, None), "{s:?}");
        }
        assert!(t.sel.add_modifier.contains(Modifier::REVERSED));
        assert!(t.is_mono());
    }

    #[test]
    fn light_and_dark_differ_and_keep_status_colours() {
        let (d, l) = (Theme::new(Mode::Dark), Theme::new(Mode::Light));
        assert_ne!(d.sel.bg, l.sel.bg);
        assert_ne!(d.dim.fg, l.dim.fg);
        for t in [d, l] {
            assert!(t.ok.fg.is_some() && t.warn.fg.is_some() && t.err.fg.is_some());
            assert_ne!(t.ok.fg, t.err.fg);
        }
    }

    #[test]
    fn quantizes_to_the_256_cube() {
        assert_eq!(nearest_256(0, 0, 0), 16);
        assert_eq!(nearest_256(255, 255, 255), 231);
        assert_eq!(nearest_256(255, 0, 0), 196);
        // A mid grey lands on the grey ramp, not the cube.
        assert!((232..=255).contains(&nearest_256(128, 128, 128)));
    }

    #[test]
    fn spinner_cycles() {
        assert_eq!(spinner(0), spinner(10));
        assert_ne!(spinner(0), spinner(1));
    }
}
