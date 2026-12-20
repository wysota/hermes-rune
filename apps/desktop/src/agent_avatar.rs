//! Agent/bot appearance: deterministic profile colors, the eight Hermes cyanotype color masks,
//! 256-cell orb artwork shape tokens, avatar asset validation, and upload normalization.
//!
//! Asset source: `apps/desktop/src/assets/agent-avatars-sheet.avif` from Hermes Desktop, converted
//! to a 16×16 WebP sheet (96px cells) so Rune can decode it without AVIF runtime libraries.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;

use hermes_protocol::ProfileRow;
use rune::{ImageLimits, Pixels};
use serde_json::{Map, Value};

pub const AVATAR_GRID: usize = 16;
pub const AVATAR_COUNT: usize = 256;
pub const DEFAULT_AVATAR_INDEX: u8 = 30;
pub const MAX_AVATAR_UPLOAD_BYTES: usize = 15_000_000;
pub const MAX_AVATAR_ASSET_BYTES: usize = 2_000_000;

/// The 256 96×96 WebP artwork cells, each length-prefixed (u32 LE). Converted from Hermes
/// Desktop's `agent-avatars-sheet.avif` (16×16 original grid); see `assets/README.md`.
const AVATAR_PACK: &[u8] = include_bytes!("../assets/agent-avatars.pack");
const CELL_EDGE: u32 = 96;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgentMask {
    pub id: &'static str,
    pub label: &'static str,
    /// Figma 17032:1351 hue used as the lighten mask in dark mode.
    pub hue: &'static str,
    /// Higher-contrast shade for light surfaces and swatches.
    pub solid: &'static str,
    hue_degrees: f32,
}

/// Figma's eight cyanotype masks in original order (blue first).
pub const AGENT_MASKS: [AgentMask; 8] = [
    AgentMask {
        id: "blue",
        label: "Blue",
        hue: "#0000f2",
        solid: "#0000f2",
        hue_degrees: 240.0,
    },
    AgentMask {
        id: "violet",
        label: "Violet",
        hue: "#6d28d9",
        solid: "#6d28d9",
        hue_degrees: 263.0,
    },
    AgentMask {
        id: "pink",
        label: "Pink",
        hue: "#b0124f",
        solid: "#b0124f",
        hue_degrees: 337.0,
    },
    AgentMask {
        id: "red",
        label: "Red",
        hue: "#c40d0d",
        solid: "#c40d0d",
        hue_degrees: 0.0,
    },
    AgentMask {
        id: "orange",
        label: "Orange",
        hue: "#a33f00",
        solid: "#a33f00",
        hue_degrees: 23.0,
    },
    AgentMask {
        id: "yellow",
        label: "Yellow",
        hue: "#f2f200",
        solid: "#9e7400",
        hue_degrees: 60.0,
    },
    AgentMask {
        id: "green",
        label: "Green",
        hue: "#00f279",
        solid: "#007a3d",
        hue_degrees: 150.0,
    },
    AgentMask {
        id: "cyan",
        label: "Cyan",
        hue: "#00f2f2",
        solid: "#00696b",
        hue_degrees: 180.0,
    },
];

pub fn brand_mask() -> AgentMask {
    AGENT_MASKS[0]
}

/// Deterministic fallback hue for a named profile, matching Desktop's `profileColor`.
/// Default/empty stays neutral (`None`).
pub fn profile_color(name: &str) -> Option<String> {
    let key = name.trim();
    if key.is_empty() || key.eq_ignore_ascii_case("default") {
        return None;
    }
    let mut hash: u32 = 0;
    for unit in key.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    Some(format!("hsl({} 68% 58%)", hash % 360))
}

fn hex_hue(hex: &str) -> Option<f32> {
    let raw = hex.trim().trim_start_matches('#');
    let expanded = if raw.len() == 3 {
        raw.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        raw.to_owned()
    };
    if expanded.len() != 6 || !expanded.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&expanded[0..2], 16).ok()? as f32 / 255.0;
    let g = u8::from_str_radix(&expanded[2..4], 16).ok()? as f32 / 255.0;
    let b = u8::from_str_radix(&expanded[4..6], 16).ok()? as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta <= f32::EPSILON {
        return None;
    }
    let sector = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    Some(sector * 60.0)
}

fn color_hue(color: &str) -> Option<f32> {
    let trimmed = color.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
    {
        let number: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-'))
            .collect();
        if let Ok(value) = number.parse::<f32>() {
            return Some(value.rem_euclid(360.0));
        }
    }
    if trimmed.starts_with('#') {
        return hex_hue(trimmed);
    }
    None
}

fn hue_distance(a: f32, b: f32) -> f32 {
    let diff = (a - b).abs();
    diff.min(360.0 - diff)
}

/// Map any profile color string (mask id, mask hex, or hsl/hex hue) to the nearest of the eight
/// masks; absent/invalid color uses the brand blue mask.
pub fn mask_for_color(color: Option<&str>) -> AgentMask {
    let Some(trimmed) = color.map(str::trim).filter(|value| !value.is_empty()) else {
        return brand_mask();
    };
    let lower = trimmed.to_ascii_lowercase();
    if let Some(exact) = AGENT_MASKS.iter().find(|mask| {
        mask.id == lower
            || mask.hue.eq_ignore_ascii_case(trimmed)
            || mask.solid.eq_ignore_ascii_case(trimmed)
    }) {
        return *exact;
    }
    let Some(hue) = color_hue(trimmed) else {
        return brand_mask();
    };
    AGENT_MASKS
        .iter()
        .copied()
        .min_by(|a, b| {
            hue_distance(a.hue_degrees, hue).total_cmp(&hue_distance(b.hue_degrees, hue))
        })
        .unwrap_or_else(brand_mask)
}

pub fn resolve_agent_mask(name: &str, meta_color: Option<&str>) -> AgentMask {
    let explicit = meta_color.map(str::trim).filter(|value| !value.is_empty());
    let color = explicit.map(str::to_owned).or_else(|| profile_color(name));
    mask_for_color(color.as_deref())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrbShape {
    pub index: u8,
    pub inverted: bool,
}

pub fn clamp_avatar_index(index: i64) -> u8 {
    index.rem_euclid(AVATAR_COUNT as i64) as u8
}

/// Parse a synced `BotMeta.shape` token (`orb:<0..255>` or `orb:<index>:inv`).
pub fn parse_orb_shape(shape: Option<&str>) -> Option<OrbShape> {
    let value = shape?.trim();
    let rest = value.strip_prefix("orb:")?;
    let (index_part, inverted) = match rest.strip_suffix(":inv") {
        Some(index) => (index, true),
        None => (rest, false),
    };
    if index_part.is_empty() || !index_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let index: usize = index_part.parse().ok()?;
    if index >= AVATAR_COUNT {
        return None;
    }
    Some(OrbShape {
        index: index as u8,
        inverted,
    })
}

pub fn format_orb_shape(index: u8, inverted: bool) -> String {
    if inverted {
        format!("orb:{}:inv", index)
    } else {
        format!("orb:{}", index)
    }
}

/// FNV-1a hash index, matching Desktop's `defaultAvatarIndexFor`.
pub fn default_avatar_index(name: &str) -> u8 {
    let key = name.trim();
    if key.is_empty() || key.eq_ignore_ascii_case("default") || key.eq_ignore_ascii_case("hermes") {
        return DEFAULT_AVATAR_INDEX;
    }
    let mut hash: u32 = 2_166_136_261;
    for unit in key.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(16_777_619);
    }
    (hash % AVATAR_COUNT as u32) as u8
}

/// The presentation fields the app reads out of `profile.yaml -> ui_meta['hermes-bots']`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotLook {
    pub title: Option<String>,
    pub color: Option<String>,
    pub shape: Option<String>,
    pub image_kind: Option<String>,
    pub custom: bool,
}

pub fn bot_look(profile: &ProfileRow) -> BotLook {
    let meta = profile.bot_meta();
    let text = |key: &str| {
        meta.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    BotLook {
        title: text("title"),
        color: text("color"),
        shape: text("shape"),
        image_kind: text("imageKind"),
        custom: meta.get("custom").and_then(Value::as_bool).unwrap_or(false),
    }
}

pub fn profile_title(profile: &ProfileRow) -> String {
    if let Some(title) = bot_look(profile).title {
        return title;
    }
    let display = profile.display_name.trim();
    if !display.is_empty() {
        return display.to_owned();
    }
    if profile.name.trim().is_empty() || profile.name.trim().eq_ignore_ascii_case("default") {
        "Hermes".to_owned()
    } else {
        profile.name.trim().to_owned()
    }
}

pub fn profile_description(profile: &ProfileRow) -> String {
    let description = profile.description.trim();
    if !description.is_empty() {
        return description.to_owned();
    }
    profile
        .bot_meta()
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedAvatar {
    pub index: u8,
    pub inverted: bool,
    pub mask: AgentMask,
    pub wants_photo: bool,
}

pub fn resolve_avatar(profile: &ProfileRow) -> ResolvedAvatar {
    let look = bot_look(profile);
    let parsed = parse_orb_shape(look.shape.as_deref());
    let index = parsed
        .map(|orb| orb.index)
        .unwrap_or_else(|| default_avatar_index(&profile.name));
    let inverted = parsed.is_some_and(|orb| orb.inverted);
    let mask = resolve_agent_mask(&profile.name, look.color.as_deref());
    let wants_photo = match look.image_kind.as_deref() {
        Some("shape") => false,
        Some("photo") => true,
        _ => profile.has_avatar,
    };
    ResolvedAvatar {
        index,
        inverted,
        mask,
        wants_photo,
    }
}

/// Copy the existing `hermes-bots` object for a configure write, dropping fields that must never
/// ride `ui_meta` (data URLs / local-only blobs).
pub fn writable_bot_meta(profile: &ProfileRow) -> Map<String, Value> {
    let mut meta = profile.bot_meta();
    for key in ["image", "chat", "pet"] {
        meta.remove(key);
    }
    meta
}

pub fn is_safe_avatar_data_url(value: &str) -> bool {
    let trimmed = value.trim().to_ascii_lowercase();
    trimmed.starts_with("data:image/png;base64,")
        || trimmed.starts_with("data:image/jpeg;base64,")
        || trimmed.starts_with("data:image/jpg;base64,")
        || trimmed.starts_with("data:image/webp;base64,")
}

/// Center-crop an uploaded PNG/JPEG/WebP to a square avatar and encode it as PNG (≤ 256px side).
/// Runs off the UI thread by callers; returns a PNG <= MAX_AVATAR_ASSET_BYTES.
pub fn normalize_avatar_photo(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if bytes.is_empty() {
        return Err("The selected image is empty.".to_owned());
    }
    if bytes.len() > MAX_AVATAR_UPLOAD_BYTES {
        return Err("Image too large (max 15 MB).".to_owned());
    }
    let limits = ImageLimits::default();
    let (width, height, rgba) = block_on(rune::decode_rgba_scaled(bytes.to_vec(), 512, limits))
        .map_err(|error| format!("Could not decode image: {error}"))?;
    if width == 0 || height == 0 {
        return Err("Could not read image dimensions.".to_owned());
    }
    let side = width.min(height);
    let offset_x = (width - side) / 2;
    let offset_y = (height - side) / 2;
    let mut cropped = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        let start = (((offset_y + y) * width + offset_x) * 4) as usize;
        let end = start + (side * 4) as usize;
        cropped.extend_from_slice(&rgba[start..end]);
    }
    let (out_w, out_h, out_rgba) = if side > 256 {
        let scaled = rune::downsample_rgba(side, side, &cropped, 256, 256)
            .map_err(|error| format!("Could not resize image: {error}"))?;
        (256, 256, scaled)
    } else {
        (side, side, cropped)
    };
    let png = rune::encode_png_rgba8(out_w, out_h, &out_rgba)
        .map_err(|error| format!("Could not encode avatar PNG: {error}"))?;
    if png.len() > MAX_AVATAR_ASSET_BYTES {
        return Err("Avatar image is too large after resizing (max 2 MB).".to_owned());
    }
    Ok((png, out_w, out_h))
}

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = Box::pin(future);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}

fn cell_bytes(index: usize) -> &'static [u8] {
    static OFFSETS: OnceLock<Vec<(usize, usize)>> = OnceLock::new();
    let offsets = OFFSETS.get_or_init(|| {
        let mut offsets = Vec::with_capacity(AVATAR_COUNT);
        let count = u32::from_le_bytes(AVATAR_PACK[0..4].try_into().expect("pack header")) as usize;
        assert_eq!(count, AVATAR_COUNT, "avatar pack cell count");
        let mut offset = 4;
        for _ in 0..count {
            let len = u32::from_le_bytes(
                AVATAR_PACK[offset..offset + 4]
                    .try_into()
                    .expect("pack length"),
            ) as usize;
            offset += 4;
            offsets.push((offset, len));
            offset += len;
        }
        offsets
    });
    let (start, len) = offsets[index.min(offsets.len() - 1)];
    &AVATAR_PACK[start..start + len]
}

fn parse_hex_rgb(hex: &str) -> [u8; 3] {
    let raw = hex.trim().trim_start_matches('#');
    let expanded = if raw.len() == 3 {
        raw.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        raw.to_owned()
    };
    let byte = |range: std::ops::Range<usize>| {
        u8::from_str_radix(expanded.get(range).unwrap_or("00"), 16).unwrap_or(0)
    };
    [byte(0..2), byte(2..4), byte(4..6)]
}

thread_local! {
    static CELL_RGBA: RefCell<HashMap<u8, Arc<[u8]>>> = RefCell::new(HashMap::new());
    static ORB_PIXELS: RefCell<HashMap<(u8, u8, bool), Pixels>> = RefCell::new(HashMap::new());
}

fn cell_rgba(index: u8) -> Arc<[u8]> {
    CELL_RGBA.with(|cache| {
        if let Some(rgba) = cache.borrow().get(&index).cloned() {
            return rgba;
        }
        let (width, height, rgba) = block_on(rune::decode_rgba_scaled(
            cell_bytes(index as usize).to_vec(),
            CELL_EDGE,
            ImageLimits::default(),
        ))
        .expect("embedded avatar cell decodes");
        assert_eq!((width, height), (CELL_EDGE, CELL_EDGE));
        let rgba: Arc<[u8]> = rgba.into();
        cache.borrow_mut().insert(index, rgba.clone());
        rgba
    })
}

/// Tinted cyanotype orb artwork for one cell: grayscale artwork with the mask applied in CSS
/// `mix-blend-mode: lighten`, plus optional invert before tinting. Cached per cell/mask/invert.
pub fn orb_pixels(mask: AgentMask, index: u8, inverted: bool) -> Pixels {
    let mask_index = AGENT_MASKS
        .iter()
        .position(|candidate| candidate.id == mask.id)
        .unwrap_or(0) as u8;
    let index = clamp_avatar_index(i64::from(index));
    ORB_PIXELS.with(|cache| {
        let key = (mask_index, index, inverted);
        if let Some(pixels) = cache.borrow().get(&key) {
            return pixels.clone();
        }
        let source = cell_rgba(index);
        let tint = parse_hex_rgb(mask.hue);
        let mut out = Vec::with_capacity(source.len());
        for pixel in source.as_chunks::<4>().0 {
            for channel in 0..3 {
                let value = if inverted {
                    255 - pixel[channel]
                } else {
                    pixel[channel]
                };
                out.push(value.max(tint[channel]));
            }
            out.push(255);
        }
        let pixels = Pixels::from_rgba(CELL_EDGE, CELL_EDGE, out);
        let mut cache = cache.borrow_mut();
        if cache.len() >= 768 {
            cache.clear();
        }
        cache.insert(key, pixels.clone());
        pixels
    })
}

/// Hashable summary of the visible avatar fields (used by Rune view memo versions).
pub fn avatar_visual_version(profile: Option<&ProfileRow>, photo_generation: u64) -> u64 {
    let Some(profile) = profile else {
        return photo_generation;
    };
    let resolved = resolve_avatar(profile);
    let mut hash = photo_generation.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    hash ^= u64::from(resolved.index);
    hash = hash.rotate_left(7) ^ u64::from(resolved.inverted);
    hash = hash.rotate_left(7)
        ^ resolved.mask.id.bytes().fold(0u64, |acc, b| {
            acc.wrapping_mul(131).wrapping_add(u64::from(b))
        });
    hash = hash.rotate_left(7) ^ u64::from(resolved.wants_photo);
    hash
}

/// Insert/replace the display metadata for a profile in tests/demo states.
pub fn set_demo_look(
    profile: &mut ProfileRow,
    color: Option<&str>,
    shape: Option<&str>,
    title: Option<&str>,
) {
    let mut meta = profile.bot_meta();
    if let Some(color) = color {
        meta.insert("color".to_owned(), Value::String(color.to_owned()));
    }
    if let Some(shape) = shape {
        meta.insert("shape".to_owned(), Value::String(shape.to_owned()));
    }
    if let Some(title) = title {
        meta.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    profile
        .ui_meta
        .insert("hermes-bots".to_owned(), Value::Object(meta));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, meta: Value) -> ProfileRow {
        let mut ui_meta = Map::new();
        if !meta.is_null() {
            ui_meta.insert("hermes-bots".to_owned(), meta);
        }
        ProfileRow {
            name: name.to_owned(),
            ui_meta,
            ..ProfileRow::default()
        }
    }

    #[test]
    fn deterministic_colors_and_masks_match_the_desktop_contract() {
        assert_eq!(profile_color("default"), None);
        assert_eq!(profile_color(""), None);
        assert_eq!(profile_color("karolina"), profile_color("karolina"));
        assert!(profile_color("karolina").unwrap().starts_with("hsl("));
        assert_eq!(resolve_agent_mask("default", None).id, "blue");
        assert_eq!(resolve_agent_mask("x", Some("#b0124f")).id, "pink");
        assert_eq!(resolve_agent_mask("x", Some("orange")).id, "orange");
        assert_eq!(resolve_agent_mask("x", Some("hsl(178 68% 58%)")).id, "cyan");
        assert_eq!(resolve_agent_mask("x", Some("hsl(240 70% 50%)")).id, "blue");
        assert_eq!(resolve_agent_mask("x", Some("not-a-color")).id, "blue");
    }

    #[test]
    fn orb_shape_tokens_parse_format_and_clamp() {
        assert_eq!(
            parse_orb_shape(Some("orb:30")),
            Some(OrbShape {
                index: 30,
                inverted: false
            })
        );
        assert_eq!(
            parse_orb_shape(Some(" orb:255:inv ")),
            Some(OrbShape {
                index: 255,
                inverted: true
            })
        );
        assert_eq!(parse_orb_shape(Some("orb:256")), None);
        assert_eq!(parse_orb_shape(Some("orb:-1")), None);
        assert_eq!(parse_orb_shape(Some("blobatar:x:cat")), None);
        assert_eq!(format_orb_shape(30, false), "orb:30");
        assert_eq!(format_orb_shape(158, true), "orb:158:inv");
        assert_eq!(clamp_avatar_index(257), 1);
        assert_eq!(clamp_avatar_index(-1), 255);
    }

    #[test]
    fn default_avatar_indices_and_look_precedence() {
        assert_eq!(default_avatar_index("default"), 30);
        assert_eq!(default_avatar_index("Hermes"), 30);
        let named = default_avatar_index("karolina");
        assert_eq!(named, default_avatar_index("karolina"));

        let default_profile = profile("default", Value::Null);
        assert_eq!(profile_title(&default_profile), "Hermes");
        let titled = profile("research", serde_json::json!({"title": "Scout"}));
        assert_eq!(profile_title(&titled), "Scout");
        let displayed = ProfileRow {
            name: "research".to_owned(),
            display_name: "Research Lab".to_owned(),
            ..ProfileRow::default()
        };
        assert_eq!(profile_title(&displayed), "Research Lab");
    }

    #[test]
    fn avatar_resolution_prefers_photo_only_when_image_kind_says_so() {
        let shape_only = profile(
            "scout",
            serde_json::json!({
                "shape": "orb:77:inv",
                "color": "#00f279",
                "imageKind": "shape"
            }),
        );
        let resolved = resolve_avatar(&shape_only);
        assert_eq!(resolved.index, 77);
        assert!(resolved.inverted);
        assert_eq!(resolved.mask.id, "green");
        assert!(!resolved.wants_photo);

        let mut photo_profile = profile(
            "scout",
            serde_json::json!({
                "shape": "orb:12",
                "imageKind": "photo"
            }),
        );
        photo_profile.has_avatar = true;
        assert!(resolve_avatar(&photo_profile).wants_photo);

        let legacy = ProfileRow {
            name: "legacy".to_owned(),
            has_avatar: true,
            ..ProfileRow::default()
        };
        assert!(resolve_avatar(&legacy).wants_photo);
    }

    #[test]
    fn writable_meta_drops_data_urls_and_preserves_unknown_fields() {
        let row = profile(
            "scout",
            serde_json::json!({
                "title": "Scout",
                "color": "#0000f2",
                "image": "data:image/png;base64,AAAA",
                "chat": {"id": "s"},
                "pet": {"x": 1},
                "pinned": true,
                "groups": ["Core"]
            }),
        );
        let meta = writable_bot_meta(&row);
        assert_eq!(meta.get("title").and_then(Value::as_str), Some("Scout"));
        assert_eq!(meta.get("pinned").and_then(Value::as_bool), Some(true));
        assert!(!meta.contains_key("image"));
        assert!(!meta.contains_key("chat"));
        assert!(!meta.contains_key("pet"));
    }

    #[test]
    fn avatar_upload_data_url_validation_and_crop() {
        assert!(is_safe_avatar_data_url("data:image/png;base64,AAAA"));
        assert!(is_safe_avatar_data_url("data:image/jpeg;base64,AAAA"));
        assert!(is_safe_avatar_data_url("data:image/webp;base64,AAAA"));
        assert!(!is_safe_avatar_data_url("data:image/svg+xml;base64,AAAA"));
        assert!(!is_safe_avatar_data_url("file:///tmp/a.png"));

        // A 4x2 PNG fixture center-crops to a 2x2 square PNG.
        let mut rgba = vec![0u8; 4 * 2 * 4];
        for pixel in rgba.chunks_mut(4) {
            pixel.copy_from_slice(&[255, 0, 0, 255]);
        }
        let input = rune::encode_png_rgba8(4, 2, &rgba).unwrap();
        let (out, w, h) = normalize_avatar_photo(&input).expect("crop works");
        assert_eq!((w, h), (2, 2));
        assert!(out.starts_with(b"\x89PNG"));
        assert!(normalize_avatar_photo(b"").is_err());
        assert!(normalize_avatar_photo(&vec![0u8; MAX_AVATAR_UPLOAD_BYTES + 1]).is_err());
    }

    #[test]
    fn avatar_pack_decodes_and_masks_cells() {
        let blue = orb_pixels(brand_mask(), 30, false);
        assert_eq!(blue.with_rgba(|w, h, _| (w, h)), Some((96, 96)));
        let green = orb_pixels(
            *AGENT_MASKS.iter().find(|m| m.id == "green").unwrap(),
            30,
            false,
        );
        assert_ne!(
            blue.with_rgba(|_, _, bytes| bytes.to_vec()),
            green.with_rgba(|_, _, bytes| bytes.to_vec())
        );
        let inverted = orb_pixels(brand_mask(), 30, true);
        assert_ne!(
            blue.with_rgba(|_, _, bytes| bytes.to_vec()),
            inverted.with_rgba(|_, _, bytes| bytes.to_vec())
        );
        // Every pack cell decodes (bounds and format sanity).
        for index in 0..AVATAR_COUNT as u8 {
            let _ = orb_pixels(brand_mask(), index, false);
        }
        assert!(cell_bytes(0).len() > 100);
    }
}
