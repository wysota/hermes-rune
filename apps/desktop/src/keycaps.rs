//! Compact square keycaps for shortcut hints (palette, settings, composer footer).
//!
//! One shared primitive keeps every keyboard hint legible on both dark and light palettes:
//! single-character keys render as exact squares, multi-character labels expand horizontally, and
//! `compact` mode folds modifier/key names to short symbols (`Ctrl+Shift+Enter` → `⌃` `⇧` `⏎`).

use rune::{Color, El, TextStyle, row, text};

use crate::theme::Palette;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Sm,
    Md,
}

impl Size {
    /// `(side, horizontal padding, radius, gap, label font)`.
    pub const fn metrics(self) -> (f32, f32, f32, f32, TextStyle) {
        match self {
            Self::Sm => (
                16.0,
                4.0,
                4.0,
                2.5,
                TextStyle::new(10.0, 600.0).lh(12.0).mono(),
            ),
            Self::Md => (
                19.0,
                5.0,
                4.5,
                3.0,
                TextStyle::new(11.0, 600.0).lh(13.0).mono(),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Row,
    Selected,
    Quiet,
    #[allow(dead_code)]
    Outline,
}

fn surface(p: &Palette, tone: Tone) -> (Color, Color, Color) {
    match tone {
        Tone::Row => (p.text.alpha(0.085), p.text_muted, p.text.alpha(0.13)),
        Tone::Selected => (p.text.alpha(0.145), p.text, p.text.alpha(0.18)),
        Tone::Quiet => (p.text.alpha(0.05), p.text_faint, p.text.alpha(0.09)),
        Tone::Outline => (Color::TRANSPARENT, p.text_muted, p.border),
    }
}

/// Render one keycap label (for example `Enter`, `Ctrl`, `Tab`, `↑`).
pub fn cap(p: &Palette, label: &str, size: Size, tone: Tone) -> El {
    let (side, pad, radius, _, font) = size.metrics();
    let label = label.trim();
    let shown = if label.is_empty() {
        String::new()
    } else if label.is_ascii() {
        label.to_ascii_uppercase()
    } else {
        label.to_owned()
    };
    let single = shown.chars().count() <= 1;
    let (fill, ink, border) = surface(p, tone);
    let mut key = row()
        .h(side)
        .min_w(side)
        .center()
        .radius(radius)
        .fill(fill)
        .border(1.0, border)
        .child(text(shown).font(font).color(ink));
    if single {
        key = key.w(side);
    } else {
        key = key.px(pad);
    }
    key
}

/// Render a left-to-right row of keycaps.
pub fn chord<I, S>(p: &Palette, labels: I, size: Size, tone: Tone) -> El
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut row_el = row().items_center().gap(size.metrics().3);
    for label in labels {
        row_el = row_el.child(cap(p, label.as_ref(), size, tone));
    }
    row_el
}

/// Approximate laid-out width of one keycap label; used for hint fitting math.
#[allow(dead_code)]
pub fn label_width(label: &str, size: Size) -> f32 {
    let (side, pad, _, _, _) = size.metrics();
    let count = label.trim().chars().count();
    if count <= 1 {
        side
    } else {
        (count as f32 * 6.8 + 2.0 * pad).max(side)
    }
}

#[allow(dead_code)]
pub fn chord_width<S: AsRef<str>>(labels: &[S], size: Size) -> f32 {
    if labels.is_empty() {
        return 0.0;
    }
    let gap = size.metrics().3;
    labels
        .iter()
        .map(|label| label_width(label.as_ref(), size))
        .sum::<f32>()
        + gap * (labels.len() as f32 - 1.0)
}

/// Convert a canonical chord (`cmd+shift+n`) or preformatted label (`Ctrl+Shift+N`) into keycap
/// labels. `compact` folds common names to short symbols.
pub fn labels_for_chord(chord: &str, compact: bool) -> Vec<String> {
    let trimmed = chord.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.contains(' ') {
        return trimmed
            .split_whitespace()
            .flat_map(|part| labels_for_chord(part, compact))
            .collect();
    }
    let mut tokens: Vec<&str> = Vec::new();
    if let Some(prefix) = trimmed.strip_suffix("++") {
        if !prefix.is_empty() {
            tokens.extend(prefix.split('+').map(str::trim).filter(|p| !p.is_empty()));
        }
        tokens.push("+");
    } else if trimmed.len() > 1 && trimmed.contains('+') {
        tokens.extend(trimmed.split('+').map(str::trim).filter(|p| !p.is_empty()));
    } else {
        tokens.push(trimmed);
    }
    tokens
        .into_iter()
        .map(|token| label_for_token(token, compact))
        .collect()
}

pub fn label_for_token(token: &str, compact: bool) -> String {
    let normalized = token.trim();
    let lower = normalized.to_ascii_lowercase();
    match lower.as_str() {
        "cmd" | "command" | "primary" | "ctrl" | "control" | "mod" => {
            if compact { "⌃" } else { "Ctrl" }.to_owned()
        }
        "alt" | "option" | "opt" => if compact { "⌥" } else { "Alt" }.to_owned(),
        "shift" => if compact { "⇧" } else { "Shift" }.to_owned(),
        "logo" | "super" | "win" | "meta" => if compact { "❖" } else { "Super" }.to_owned(),
        "enter" | "return" => if compact { "⏎" } else { "Enter" }.to_owned(),
        "escape" | "esc" => if compact { "⎋" } else { "Esc" }.to_owned(),
        "tab" => if compact { "⇥" } else { "Tab" }.to_owned(),
        "space" => if compact { "␣" } else { "Space" }.to_owned(),
        "backspace" => if compact { "⌫" } else { "Backspace" }.to_owned(),
        "delete" | "del" => if compact { "⌦" } else { "Delete" }.to_owned(),
        "up" | "arrowup" => "↑".to_owned(),
        "down" | "arrowdown" => "↓".to_owned(),
        "left" | "arrowleft" => "←".to_owned(),
        "right" | "arrowright" => "→".to_owned(),
        "=" | "plus" => "+".to_owned(),
        _ if normalized.is_empty() => String::new(),
        _ => normalized.to_ascii_uppercase(),
    }
}

/// Render a canonical chord (or preformatted shortcut string) as keycaps.
pub fn from_chord(p: &Palette, chord: &str, size: Size, tone: Tone, compact: bool) -> El {
    let labels = labels_for_chord(chord, compact);
    self::chord(p, labels, size, tone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_for_chord_maps_canonical_chords_and_compact_symbols() {
        assert_eq!(
            labels_for_chord("cmd+shift+n", false),
            ["Ctrl", "Shift", "N"]
        );
        assert_eq!(labels_for_chord("cmd+shift+n", true), ["⌃", "⇧", "N"]);
        assert_eq!(labels_for_chord("ctrl+f", false), ["Ctrl", "F"]);
        assert_eq!(labels_for_chord("cmd+=", false), ["Ctrl", "+"]);
        assert_eq!(labels_for_chord("Alt+Backspace", true), ["⌥", "⌫"]);
        assert_eq!(
            labels_for_chord("Ctrl+K Ctrl+C", false),
            ["Ctrl", "K", "Ctrl", "C"]
        );
        assert_eq!(labels_for_chord("", false), Vec::<String>::new());
    }

    #[test]
    fn width_estimate_grows_with_labels_and_gaps() {
        let one = chord_width(&["N"], Size::Sm);
        let two = chord_width(&["Ctrl", "N"], Size::Sm);
        assert!(two > one);
        assert!(chord_width(&["Ctrl", "Shift", "N"], Size::Md) > two);
    }
}
