#![cfg(all(feature = "bevy", feature = "egui"))]

//! Keycap Palette + holocron dimensional chrome for the Civis HUD.
//!
//! Canonical tokens: Phenotype `keycap-palette` (`#7ebab5` accent, midnight
//! surfaces `#090a0c`–`#1a1e24`, WCAG-AA text ramp). Typography: Montserrat
//! (body/UI), Bricolage Grotesque (display/headings), JetBrains Mono (numeric).
//!
//! **Neon-as-signal:** teal lives on edges/glows/active strokes only — never
//! large fills. Cheap dimensional pass (egui): inner bevel, top-45% gloss,
//! colored rim glow, ease-out motion + scale-on-select + micro-jitter.
//!
//! **Holocron 3D dimensionality (5 moves) — current status:**
//!
//! | # | Move                              | Status                                            |
//! |---|-----------------------------------|---------------------------------------------------|
//! | 1 | Tilt panels to 3D quads           | DEFERRED (egui has no perspective). See [§3D deferred plan]. |
//! | 2 | WGSL specular-sweep + fresnel rim | PARTIAL (2D `specular_sweep` + 2-pass `rim_glow`). |
//! | 3 | Moving curved-perspective bg      | DEFERRED (WGSL full-screen quad).                 |
//! | 4 | Bevel + top-gloss                 | IMPLEMENTED (`blade_frame`, `gloss_sheen`, `liquid_glass_finish`). |
//! | 5 | Non-linear easing + scale-on-select | PARTIAL — this pass animates it (`ease_towards`, `FlyoutAnim`, `RimPalette`). |
//!
//! §3D deferred plan: when we move off egui, swap to `bevy_ui` 3D nodes for
//! moves 1+2 and add a custom WGSL material for the background plasma (move 3).
//! Tracked outside this module so the egui pass stays shippable on its own.

use bevy::log::warn;
use bevy::prelude::SystemSet;
use bevy_egui::{egui, EguiContexts};
use egui::{FontData, FontFamily, FontId, TextStyle};

/// Per-frame UI animation knob. Used by holocron motion to ease a value
/// (0..=1) toward a target with `ease_out_cubic` rather than snapping.
///
/// `half_life_ms` is the time for the gap to halve; `ease_towards` resolves
/// the curve analytically so it converges in `O(1)` regardless of dt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiAnimState {
    /// Current eased value (0..=1).
    pub current: f32,
    /// Target the value is easing toward (0..=1).
    pub target: f32,
    /// Half-life of the gap, in milliseconds. Smaller = snappier.
    pub half_life_ms: f32,
}

impl Default for UiAnimState {
    fn default() -> Self {
        Self {
            current: 0.0,
            target: 0.0,
            half_life_ms: 90.0,
        }
    }
}

impl UiAnimState {
    /// Set the target to `to_open`. Resets `current` to 0 when transitioning
    /// closed→open so the flyout animates up from scratch.
    pub fn set_open(&mut self, to_open: bool) {
        let new_target = if to_open { 1.0 } else { 0.0 };
        if to_open {
            // opening: restart the animation from fully closed regardless of the
            // previous settled state (both opening from closed AND re-opening an
            // already-open panel restart from 0).
            self.current = 0.0;
        }
        self.target = new_target;
    }

    /// True while still animating (within a small epsilon of the target).
    pub fn is_settled(&self) -> bool {
        (self.current - self.target).abs() < 0.001
    }
}

/// Step `state` toward its target by `dt` seconds, applying `ease_out_cubic`
/// to the residual gap. The half-life model means a stable animation regardless
/// of frame rate: 90ms half-life ≈ a ~220ms perceived settle, matching the
/// 140–180ms flyout spec in `docs/design/ui-design-language.md` §8.2.
pub fn ease_towards(state: &mut UiAnimState, dt: f32) {
    if state.half_life_ms <= 0.0 {
        state.current = state.target;
        return;
    }
    // Fraction of the gap closed this frame: 1 - 2^(-dt_ms / half_life_ms).
    let dt_ms = (dt * 1000.0).max(0.0);
    let k = 1.0 - 0.5_f32.powf(dt_ms / state.half_life_ms);
    let gap = state.target - state.current;
    let eased_gap = gap * ease_out_cubic(k.clamp(0.0, 1.0));
    state.current += eased_gap;
    if (state.target - state.current).abs() < 0.0005 {
        state.current = state.target;
    }
}

// ── Banner alpha (outcome / game-over entrance + hold + exit) ──────────────

/// Smoothstep ramp length for outcome and game-over banners. Matches the
/// polish motion language: 350-450ms is the perceived-snappy threshold.
pub const BANNER_FADE_IN_SECS: f32 = 0.45;

/// Time the banner holds at full alpha so the player has time to read it
/// before it starts fading out.
pub const BANNER_HOLD_SECS: f32 = 4.0;

/// Linear fade-out length at the end of the banner lifetime.
pub const BANNER_FADE_OUT_SECS: f32 = 1.0;

/// Total visible lifetime of a banner (fade-in + hold + fade-out).
pub const BANNER_LIFETIME_SECS: f32 = BANNER_FADE_IN_SECS + BANNER_HOLD_SECS + BANNER_FADE_OUT_SECS;

/// Compute the alpha multiplier for an outcome/game-over banner given its
/// age in seconds since it became visible.
///
/// Curve:
/// - 0..`BANNER_FADE_IN_SECS`: smoothstep ramp 0 -> 1
/// - `BANNER_FADE_IN_SECS`..(`BANNER_FADE_IN_SECS`+`BANNER_HOLD_SECS`): 1.0
/// - (`BANNER_FADE_IN_SECS`+`BANNER_HOLD_SECS`)..`BANNER_LIFETIME_SECS`:
///   linear 1.0 -> 0.0
/// - >`BANNER_LIFETIME_SECS` or <0: clamped to 0.0 (clock skew, paused
///   menu, end of life)
#[must_use]
pub fn banner_alpha(age_secs: f32) -> f32 {
    if age_secs <= 0.0 || age_secs >= BANNER_LIFETIME_SECS {
        return 0.0;
    }
    if age_secs < BANNER_FADE_IN_SECS {
        // Smoothstep: 3t^2 - 2t^3 where t = age / fade_in
        let t = age_secs / BANNER_FADE_IN_SECS;
        let s = t * t * (3.0 - 2.0 * t);
        s.clamp(0.0, 1.0)
    } else if age_secs < BANNER_FADE_IN_SECS + BANNER_HOLD_SECS {
        1.0
    } else {
        // Linear fade-out across the final BANNER_FADE_OUT_SECS
        let t = (age_secs - BANNER_FADE_IN_SECS - BANNER_HOLD_SECS) / BANNER_FADE_OUT_SECS;
        (1.0 - t).clamp(0.0, 1.0)
    }
}

/// Apply an alpha multiplier to a color, preserving its RGB hue.
#[must_use]
pub fn fade_color(base: egui::Color32, alpha: f32) -> egui::Color32 {
    let a = alpha.clamp(0.0, 1.0);
    egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), (base.a() as f32 * a) as u8)
}

/// Per-category rim palette: returns the outer-glow + inner-glow color pair for
/// a given category accent and focus state. Honors the holocron design law
/// ("colored rim glow, not white") and the "neon-as-signal" rule (the rim
/// color tracks the category's semantic accent, not the chrome teal).
#[must_use]
pub fn rim_palette(accent: egui::Color32, focused: bool) -> RimColors {
    if focused {
        RimColors {
            outer: accent.gamma_multiply(0.65),
            outer_soft: accent.gamma_multiply(0.30),
            inner: accent.gamma_multiply(0.45),
        }
    } else {
        // Hover (or any non-focused active state): a smaller, dimmer bloom in
        // the category accent. `rim_glow_for` gates idle with no-op so we only
        // see this branch when something is being interacted with.
        RimColors {
            outer: accent.gamma_multiply(0.32),
            outer_soft: accent.gamma_multiply(0.14),
            inner: accent.gamma_multiply(0.18),
        }
    }
}

/// Triple of rim-glow colors for one focus level.
#[derive(Debug, Clone, Copy)]
pub struct RimColors {
    /// Outer 1.5px stroke (closer pass).
    pub outer: egui::Color32,
    /// Outer 1.5px stroke (softer, expanded pass).
    pub outer_soft: egui::Color32,
    /// Inner 1.0px stroke (lifts the edge off the panel fill).
    pub inner: egui::Color32,
}

// ===========================================================================
// Keycap Palette — locked sRGB (dark mode primary)
// ===========================================================================

/// Primary teal accent (`#7ebab5`).
pub const KC_ACCENT: egui::Color32 = egui::Color32::from_rgb(126, 186, 181);
/// Accent hover (`#95ccc8`).
pub const KC_ACCENT_HOVER: egui::Color32 = egui::Color32::from_rgb(149, 204, 200);
/// Accent active/pressed (`#6aa8a3`).
pub const KC_ACCENT_ACTIVE: egui::Color32 = egui::Color32::from_rgb(106, 168, 163);
/// Accent dim / trace (`#569691`).
pub const KC_ACCENT_DIM: egui::Color32 = egui::Color32::from_rgb(86, 150, 145);
/// Secondary surface / slate (`#353a40`).
pub const KC_SLATE: egui::Color32 = egui::Color32::from_rgb(53, 58, 64);

/// Deepest midnight background (`#090a0c`).
pub const KC_BG: egui::Color32 = egui::Color32::from_rgb(9, 10, 12);
/// Alt background (`#0e1014`).
pub const KC_BG_ALT: egui::Color32 = egui::Color32::from_rgb(14, 16, 20);
/// Soft surface (`#14171b`).
pub const KC_BG_SOFT: egui::Color32 = egui::Color32::from_rgb(20, 23, 27);
/// Elevated surface / glass base (`#1a1e24`).
pub const KC_BG_ELV: egui::Color32 = egui::Color32::from_rgb(26, 30, 36);
/// Primary text (`#f6f5f5`).
pub const KC_TEXT_1: egui::Color32 = egui::Color32::from_rgb(246, 245, 245);
/// Secondary text (`#a8adb5`).
pub const KC_TEXT_2: egui::Color32 = egui::Color32::from_rgb(168, 173, 181);
/// Muted text (`#6b7280`).
pub const KC_TEXT_3: egui::Color32 = egui::Color32::from_rgb(107, 114, 128);
/// Divider / hairline (`#1f2329`).
pub const KC_DIVIDER: egui::Color32 = egui::Color32::from_rgb(31, 35, 41);
/// Code / numeric well (`#060708`).
pub const KC_CODE_BG: egui::Color32 = egui::Color32::from_rgb(6, 7, 8);

// --- Surface ramp (aliases onto Keycap dark tokens) -------------------------

/// Void scrim behind modals (`KC_BG` @ high alpha).
pub const INK_0: egui::Color32 = egui::Color32::from_rgba_premultiplied(9, 10, 12, 244);
/// Blade shadow / letterbox (`KC_BG_ALT`).
pub const INK_1: egui::Color32 = egui::Color32::from_rgba_premultiplied(14, 16, 20, 240);
/// Primary panel fill (`KC_BG_ELV`).
pub const GRAPHITE_900: egui::Color32 = egui::Color32::from_rgba_premultiplied(26, 30, 36, 236);
/// Inset wells (`KC_BG_SOFT`).
pub const GRAPHITE_800: egui::Color32 = egui::Color32::from_rgba_premultiplied(20, 23, 27, 236);
/// Chips / inactive buttons (`KC_SLATE`).
pub const GRAPHITE_700: egui::Color32 = egui::Color32::from_rgba_premultiplied(53, 58, 64, 238);
/// Hover raised surface (between soft and slate).
pub const GRAPHITE_600: egui::Color32 = egui::Color32::from_rgba_premultiplied(42, 47, 54, 240);
/// Pressed blade.
pub const GRAPHITE_500: egui::Color32 = egui::Color32::from_rgb(36, 41, 48);
/// Bevel highlight (lifted edge).
pub const STEEL_400: egui::Color32 = egui::Color32::from_rgb(72, 78, 88);
/// Inactive widget stroke.
pub const STEEL_300: egui::Color32 = egui::Color32::from_rgb(58, 64, 74);
/// Tick / disabled chrome.
pub const STEEL_200: egui::Color32 = egui::Color32::from_rgb(90, 96, 106);

// --- Text -------------------------------------------------------------------

pub const TEXT_HI: egui::Color32 = KC_TEXT_1;
pub const TEXT_MID: egui::Color32 = KC_TEXT_2;
pub const TEXT_LOW: egui::Color32 = KC_TEXT_3;
pub const TEXT_DISABLED: egui::Color32 = egui::Color32::from_rgb(70, 76, 86);

// --- Active signal (teal edge/glow only) ------------------------------------

pub const NEON: egui::Color32 = KC_ACCENT;
pub const NEON_HI: egui::Color32 = KC_ACCENT_HOVER;
pub const NEON_DIM: egui::Color32 = KC_ACCENT_DIM;

/// Warm semantic gold (treasury / caution) — not the chrome accent.
pub const AMBER: egui::Color32 = egui::Color32::from_rgb(242, 179, 61);
pub const AMBER_HI: egui::Color32 = egui::Color32::from_rgb(255, 227, 160);

// --- Holo projection tier (teal-tinted, not chrome fill) --------------------

pub const HOLO_CYAN: egui::Color32 = KC_ACCENT_HOVER;
pub const HOLO_CORE: egui::Color32 = HOLO_CYAN;
pub const HOLO_GLOW: egui::Color32 = KC_ACCENT_DIM;
pub const HOLO_DEEP: egui::Color32 = egui::Color32::from_rgb(14, 40, 44);
pub const HOLO_ABERR_R: egui::Color32 = egui::Color32::from_rgb(255, 59, 107);
pub const HOLO_ABERR_B: egui::Color32 = egui::Color32::from_rgb(59, 123, 255);

// --- Semantic status --------------------------------------------------------

pub const OK: egui::Color32 = egui::Color32::from_rgb(90, 200, 140);
pub const WARN: egui::Color32 = AMBER;
pub const DANGER: egui::Color32 = egui::Color32::from_rgb(240, 85, 107);
pub const MANA: egui::Color32 = egui::Color32::from_rgb(155, 123, 240);

// --- Holocron deck (Keycap midnight glass) ------------------------------------

pub const DECK_BG: egui::Color32 = KC_BG;
/// Frosted glass (`KC_BG_ELV` @ ~86% alpha).
pub const DECK_GLASS: egui::Color32 = egui::Color32::from_rgba_premultiplied(26, 30, 36, 220);
/// Hairline on glass (`KC_DIVIDER` @ stronger contrast).
pub const DECK_BORDER: egui::Color32 = egui::Color32::from_rgba_premultiplied(31, 35, 41, 195);
/// Primary chrome accent — Keycap teal (was holocron amber).
pub const DECK_ACCENT: egui::Color32 = KC_ACCENT;
/// Back-compat alias → [`DECK_ACCENT`].
pub const DECK_AMBER: egui::Color32 = DECK_ACCENT;
pub const DECK_SUCCESS: egui::Color32 = OK;
pub const DECK_TEXT: egui::Color32 = KC_TEXT_1;
pub const DECK_TEXT_MID: egui::Color32 = KC_TEXT_2;

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;
pub const SPACE_XXL: f32 = 32.0;

pub const RADIUS_PANEL: u8 = 12;
pub const RADIUS_BTN: u8 = 8;
pub const DECK_BLUR_PX: f32 = 20.0;

pub const RADIUS: u8 = 8;
pub const RADIUS_SM: u8 = 6;
pub const RADIUS_LG: u8 = 12;

pub const ACCENT: egui::Color32 = NEON;
pub const ACCENT_HI: egui::Color32 = NEON_HI;
pub const GOLD: egui::Color32 = AMBER;
pub const GREEN: egui::Color32 = OK;
pub const RED: egui::Color32 = DANGER;
pub const VIOLET: egui::Color32 = MANA;
pub const BG_DEEP: egui::Color32 = INK_0;
pub const PANEL_FILL: egui::Color32 = GRAPHITE_900;
/// Elevated chip / badge background — layer 2 tint above PANEL_FILL.
pub const CHIP_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(31, 37, 52, 235);
pub const SURFACE: egui::Color32 = GRAPHITE_700;
pub const SURFACE_HI: egui::Color32 = GRAPHITE_600;
pub const INSET_FILL: egui::Color32 = GRAPHITE_800;
pub const DIM: egui::Color32 = TEXT_MID;
pub const TEXT: egui::Color32 = TEXT_HI;
pub const BORDER: egui::Color32 = STEEL_300;
pub const HAIRLINE: egui::Color32 = KC_DIVIDER;

/// Console ease-out: `cubic-bezier(0.16, 1, 0.3, 1)` — never linear HUD motion.
#[must_use]
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// XMB-style scale: selected/hovered grow; idle slots shrink slightly.
#[must_use]
pub fn selection_scale(selected: bool, hovered: bool) -> f32 {
    if selected {
        1.04
    } else if hovered {
        1.02
    } else {
        0.97
    }
}

/// Sub-pixel jitter so motion reads "console" not "web slider".
#[must_use]
pub fn micro_jitter(time: f64, id: u64) -> egui::Vec2 {
    let t = time as f32 * 14.0 + id as f32 * 0.37;
    let amp = ease_out_cubic(((t * 0.25).fract() * 4.0).min(1.0));
    egui::vec2(t.sin() * 0.35 * amp, (t * 1.3).cos() * 0.28 * amp)
}

/// Id marking that Keycap fonts were installed (egui::Id::new is not const).
fn font_installed_id() -> egui::Id {
    egui::Id::new("kc_fonts_installed")
}

fn bricolage_loaded_id() -> egui::Id {
    egui::Id::new("kc_bricolage_loaded")
}

/// Safe display FontId: uses the Bricolage display family ONLY if it is bound
/// in this context's fonts, otherwise falls back to Proportional. Referencing
/// an unbound `FontFamily::Name` panics egui ("not bound to any fonts"), so all
/// display-font use sites MUST go through this helper.
#[must_use]
pub fn display_font(ctx: &egui::Context, size: f32) -> FontId {
    let bricolage_family_bound = ctx.fonts(|f| {
        f.families()
            .iter()
            .any(|fam| *fam == FontFamily::Name("bricolage".into()))
    });

    let bricolage_loaded = ctx
        .data(|d| d.get_temp::<bool>(bricolage_loaded_id()))
        .unwrap_or(false);

    if bricolage_family_bound && bricolage_loaded {
        FontId::new(size, FontFamily::Name("bricolage".into()))
    } else {
        FontId::new(size, FontFamily::Proportional)
    }
}

/// Register Montserrat / Bricolage / JetBrains from `assets/fonts/` (once).
pub fn install_keycap_fonts(ctx: &egui::Context) {
    let flag = font_installed_id();
    if ctx.data(|d| d.get_temp::<bool>(flag).unwrap_or(false)) {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    let any_loaded = try_load_font_files(&mut fonts);
    if any_loaded {
        let bricolage_bound = wire_font_families(&mut fonts);
        ctx.set_fonts(fonts);
        ctx.data_mut(|d| d.insert_temp(bricolage_loaded_id(), bricolage_bound));
    } else {
        ctx.data_mut(|d| d.insert_temp(bricolage_loaded_id(), false));
        warn!("No Bevy HUD fonts loaded from {:?}", font_assets_dir());
    }
    ctx.data_mut(|d| d.insert_temp(flag, true));
}

fn try_load_font_files(fonts: &mut egui::FontDefinitions) -> bool {
    let base = font_assets_dir();
    let entries = [
        ("montserrat", "Montserrat-Regular.ttf"),
        ("montserrat-bold", "Montserrat-SemiBold.ttf"),
        ("jetbrains", "JetBrainsMono-Regular.ttf"),
        ("bricolage", "BricolageGrotesque-SemiBold.ttf"),
    ];
    let mut ok = false;
    for (name, file) in entries {
        let path = base.join(file);
        match std::fs::read(&path) {
            Ok(bytes) => {
                fonts.font_data.insert(
                    name.into(),
                    std::sync::Arc::new(FontData::from_owned(bytes)),
                );
                ok = true;
            }
            Err(err) => {
                warn!("Failed to load HUD font {}: {}", file, err);
            }
        }
    }
    ok
}

fn font_assets_dir() -> std::path::PathBuf {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
    if manifest.is_dir() {
        return manifest;
    }
    if let Ok(cwd) = std::env::current_dir() {
        for candidate in [
            cwd.join("clients/bevy-ref/assets/fonts"),
            cwd.join("assets/fonts"),
        ] {
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [
                dir.join("assets/fonts"),
                dir.join("clients/bevy-ref/assets/fonts"),
            ] {
                if candidate.is_dir() {
                    return candidate;
                }
            }
        }
    }
    manifest
}

fn wire_font_families(fonts: &mut egui::FontDefinitions) -> bool {
    // CRITICAL: only bind a family to a font key that was actually loaded into
    // `font_data`. Binding FontFamily::Name to a missing key panics egui on the
    // first text render ("not bound to any fonts"). A custom Name family with
    // no valid font ALSO panics if referenced.
    let has = |k: &str| fonts.font_data.contains_key(k);

    if has("montserrat") {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "montserrat".into());
    }
    if has("jetbrains") {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "jetbrains".into());
    }

    let mut bricolage_bound = false;
    if has("bricolage") {
        fonts.families.insert(
            FontFamily::Name("bricolage".into()),
            vec!["bricolage".into()],
        );
        bricolage_bound = true;
    }

    if has("montserrat-bold") {
        let mut bold_stack: Vec<String> = vec!["montserrat-bold".into()];
        if has("montserrat") {
            bold_stack.push("montserrat".into());
        }
        fonts
            .families
            .insert(FontFamily::Name("montserrat-bold".into()), bold_stack);
    }

    bricolage_bound
}

/// Schedule set for the one-time global egui theme + font application.
///
/// All `EguiPrimaryContextPass` UI systems should order `.after(UiThemeSet)` so
/// fonts, `Visuals`, and text styles are applied before any panel renders on
/// frame 0 (preventing unstyled-frame flashes).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UiThemeSet;

fn theme_applied_id() -> egui::Id {
    egui::Id::new("civis_global_theme_applied_v1")
}

/// Apply the global Civis theme + fonts once per `egui::Context`.
///
/// Re-applying `ctx.set_style` / `ctx.set_fonts` every frame causes visible
/// text/texture flicker; gating on a context-local flag guarantees frame 0 is
/// fully styled before any widget renders while subsequent frames are a cheap
/// no-op.
pub fn ensure_theme_applied(ctx: &egui::Context) {
    let flag = theme_applied_id();
    if ctx.data(|d| d.get_temp::<bool>(flag).unwrap_or(false)) {
        return;
    }
    apply_theme(ctx);
    ctx.data_mut(|d| d.insert_temp(flag, true));
}

/// Bevy `EguiPrimaryContextPass` system that applies the global Civis theme
/// once before any panel draws.
pub fn ensure_theme_system(mut contexts: EguiContexts) {
    if let Ok(ctx) = contexts.ctx_mut() {
        ensure_theme_applied(ctx);
    }
}

/// Apply Keycap chrome theme + typography to the egui context.
pub fn apply_theme(ctx: &egui::Context) {
    install_keycap_fonts(ctx);
    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::dark();
    let r = egui::CornerRadius::same(RADIUS);
    v.panel_fill = GRAPHITE_900;
    v.window_fill = GRAPHITE_900;
    v.window_corner_radius = r;
    v.window_stroke = egui::Stroke::new(1.0, STEEL_300);
    v.override_text_color = Some(TEXT_HI);
    apply_widget_visuals(&mut v, r);
    v.selection.bg_fill = NEON.gamma_multiply(0.12);
    v.selection.stroke = egui::Stroke::new(1.0, NEON);
    v.window_shadow = panel_shadow();
    v.popup_shadow = panel_shadow();
    style.visuals = v;
    apply_type_scale(&mut style);
    style.animation_time = 0.14;
    ctx.set_style(style);
}

fn apply_widget_visuals(v: &mut egui::Visuals, r: egui::CornerRadius) {
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, HAIRLINE);
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, TEXT_MID);
    v.widgets.inactive.corner_radius = r;
    v.widgets.inactive.bg_fill = GRAPHITE_700;
    v.widgets.inactive.weak_bg_fill = GRAPHITE_700;
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, STEEL_300);
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT_MID);
    v.widgets.hovered.corner_radius = r;
    v.widgets.hovered.bg_fill = GRAPHITE_600;
    v.widgets.hovered.weak_bg_fill = GRAPHITE_600;
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, NEON.gamma_multiply(0.5));
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, TEXT_HI);
    v.widgets.active.corner_radius = r;
    v.widgets.active.bg_fill = GRAPHITE_500;
    v.widgets.active.weak_bg_fill = GRAPHITE_500;
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, NEON);
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0, TEXT_HI);
    v.widgets.open.corner_radius = r;
    v.widgets.open.bg_fill = GRAPHITE_600;
    v.widgets.open.bg_stroke = egui::Stroke::new(1.0, STEEL_300);
}

pub fn apply_type_scale(style: &mut egui::Style) {
    use FontFamily::{Monospace, Proportional};
    // Headings use Proportional (Montserrat once loaded) — NOT a custom Name
    // family. Referencing `FontFamily::Name("bricolage")` in a TextStyle panics
    // egui if the family is not bound yet at render time (font load is async /
    // may fail). Deliberate Bricolage display use goes through `display_font()`,
    // which checks the binding per-frame. This keeps the HUD crash-proof.
    style.text_styles = [
        (TextStyle::Heading, FontId::new(16.0, Proportional)),
        (
            TextStyle::Name("Display".into()),
            FontId::new(22.0, Proportional),
        ),
        (TextStyle::Body, FontId::new(13.5, Proportional)),
        (TextStyle::Button, FontId::new(11.5, Proportional)),
        (TextStyle::Small, FontId::new(10.5, Proportional)),
        (TextStyle::Monospace, FontId::new(14.0, Monospace)),
        (
            TextStyle::Name("NumericSm".into()),
            FontId::new(11.5, Monospace),
        ),
        (
            TextStyle::Name("Coord".into()),
            FontId::new(12.0, Monospace),
        ),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = egui::Margin::same(14);
}

pub fn deck_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 4],
        blur: DECK_BLUR_PX as u8,
        spread: 0,
        color: egui::Color32::from_black_alpha(100),
    }
}

pub fn deck_rim_frame(margin: egui::Margin) -> egui::Frame {
    egui::Frame::NONE
        .fill(DECK_GLASS)
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, DECK_BORDER))
        .corner_radius(egui::CornerRadius::same(RADIUS_PANEL))
        .shadow(deck_shadow())
}

pub fn deck_chip(ui: &mut egui::Ui, label: &str, value: &str, accent: egui::Color32) {
    egui::Frame::NONE
        .fill(DECK_BG.gamma_multiply(0.55))
        .corner_radius(egui::CornerRadius::same(RADIUS_BTN))
        .stroke(egui::Stroke::new(1.0, DECK_BORDER))
        .inner_margin(egui::Margin::symmetric(SPACE_MD as i8, SPACE_XS as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(label.to_uppercase())
                        .color(DECK_TEXT_MID)
                        .small(),
                );
                ui.label(
                    egui::RichText::new(value)
                        .monospace()
                        .color(DECK_TEXT)
                        .strong(),
                );
            });
            let r = ui.min_rect();
            ui.painter().hline(
                r.x_range(),
                r.top() + 1.0,
                egui::Stroke::new(1.5, accent.gamma_multiply(0.85)),
            );
        });
}

pub fn panel_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: egui::Color32::from_black_alpha(90),
    }
}

pub fn floating_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 8],
        blur: 22,
        spread: 0,
        color: egui::Color32::from_black_alpha(135),
    }
}

pub fn modal_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 14],
        blur: 36,
        spread: 2,
        color: egui::Color32::from_black_alpha(170),
    }
}

pub fn frame_e0(margin: egui::Margin) -> egui::Frame {
    egui::Frame::NONE
        .fill(GRAPHITE_900)
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, STEEL_300.gamma_multiply(0.6)))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .shadow(panel_shadow())
}

pub fn frame_e1(margin: egui::Margin) -> egui::Frame {
    egui::Frame::NONE
        .fill(GRAPHITE_900)
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, STEEL_300.gamma_multiply(0.7)))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .shadow(floating_shadow())
}

pub fn frame_e2(margin: egui::Margin) -> egui::Frame {
    egui::Frame::NONE
        .fill(INK_1)
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, STEEL_300.gamma_multiply(0.8)))
        .corner_radius(egui::CornerRadius::same(RADIUS_LG))
        .shadow(modal_shadow())
}

pub fn panel_frame(margin: egui::Margin) -> egui::Frame {
    frame_e0(margin)
}

pub fn accent_frame(margin: egui::Margin, accent: egui::Color32) -> egui::Frame {
    egui::Frame::NONE
        .fill(GRAPHITE_900)
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, accent.gamma_multiply(0.55)))
        .corner_radius(egui::CornerRadius::same(RADIUS))
        .shadow(floating_shadow())
}

pub fn scrim(painter: &egui::Painter, rect: egui::Rect, alpha: u8) {
    painter.rect_filled(
        rect,
        0.0,
        egui::Color32::from_rgba_unmultiplied(9, 10, 12, alpha),
    );
}

/// Xbox-style 2-tone inset bevel (Keycap divider + steel highlight).
pub fn blade_frame(painter: &egui::Painter, rect: egui::Rect, pressed: bool) {
    let (hi, lo) = if pressed {
        (INK_1, STEEL_400)
    } else {
        (STEEL_400, INK_1)
    };
    let hi_stroke = egui::Stroke::new(1.0, hi);
    let lo_stroke = egui::Stroke::new(1.0, lo);
    let (tl, tr, bl, br) = (
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    );
    painter.line_segment([tl, tr], hi_stroke);
    painter.line_segment([tl, bl], hi_stroke);
    painter.line_segment([bl, br], lo_stroke);
    painter.line_segment([tr, br], lo_stroke);
}

/// Top ~45% gloss gradient (white 35% → transparent) — holocron "wet glass".
pub fn gloss_sheen(painter: &egui::Painter, rect: egui::Rect) {
    let h = rect.height() * 0.45;
    if h < 1.0 {
        return;
    }
    let gloss = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + h));
    let mut mesh = egui::Mesh::default();
    let c_top = egui::Color32::from_white_alpha(110);
    let c_bot = egui::Color32::TRANSPARENT;
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(gloss.left_top(), c_top);
    mesh.colored_vertex(gloss.right_top(), c_top);
    mesh.colored_vertex(gloss.right_bottom(), c_bot);
    mesh.colored_vertex(gloss.left_bottom(), c_bot);
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Draw a 2-pass outer rim bloom in `accent` (the holocron colored-rim rule).
/// The 2-pass (close + soft) reads as a thin lit halo on a dark surface, not
/// a flat white outline. Use [`rim_palette`] for category-aware color choices.
pub fn rim_glow(painter: &egui::Painter, rect: egui::Rect, accent: egui::Color32, radius: u8) {
    for (expand, alpha) in [(4.0, 0.45_f32), (9.0, 0.22)] {
        painter.rect_stroke(
            rect.expand(expand),
            radius as f32 + expand * 0.25,
            egui::Stroke::new(1.5, accent.gamma_multiply(alpha)),
            egui::StrokeKind::Outside,
        );
    }
}

/// 2-pass rim bloom tinted by the category accent. `focused` picks the brighter
/// (lit) pair; `hovered` the dimmer hover pair; idle has no rim (just the
/// panel stroke from the Frame). Used by the bottom tool palette so each
/// category glows in its own color when active (Life=green, Disaster=red, …).
pub fn rim_glow_for(
    painter: &egui::Painter,
    rect: egui::Rect,
    accent: egui::Color32,
    radius: u8,
    focused: bool,
    hovered: bool,
) {
    let p = if focused {
        rim_palette(accent, true)
    } else if hovered {
        rim_palette(accent, false)
    } else {
        return;
    };
    // Outer 1.5px stroke (close + soft pass — same model as `rim_glow`).
    for (expand, alpha) in [(4.0_f32, p.outer), (9.0, p.outer_soft)] {
        painter.rect_stroke(
            rect.expand(expand),
            radius as f32 + expand * 0.25,
            egui::Stroke::new(1.5, alpha),
            egui::StrokeKind::Outside,
        );
    }
    // Inner 1.0px stroke lifts the lit edge off the fill.
    if p.inner != egui::Color32::TRANSPARENT {
        painter.rect_stroke(
            rect.shrink(1.2),
            radius as f32,
            egui::Stroke::new(1.0, p.inner),
            egui::StrokeKind::Inside,
        );
    }
}

/// Cheap dimensional finish: bevel + gloss; optional teal rim when focused.
pub fn panel_finish(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: u8,
    pressed: bool,
    focused: bool,
) {
    blade_frame(painter, rect, pressed);
    gloss_sheen(painter, rect);
    if focused {
        rim_glow(painter, rect, KC_ACCENT, radius);
        inner_glow(painter, rect, KC_ACCENT, radius);
    }
}

/// Like [`panel_finish`] but tints the rim with the supplied accent (used by
/// the tool palette so each category's rim glows in its own color).
pub fn panel_finish_accent(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: u8,
    pressed: bool,
    focused: bool,
    accent: egui::Color32,
) {
    blade_frame(painter, rect, pressed);
    gloss_sheen(painter, rect);
    if focused {
        rim_glow(painter, rect, accent, radius);
        inner_glow(painter, rect, accent, radius);
    }
}

/// Legacy top sheen → full dimensional finish at rest.
pub fn top_sheen(painter: &egui::Painter, rect: egui::Rect) {
    panel_finish(painter, rect, RADIUS_PANEL, false, false);
}

pub fn inner_glow(painter: &egui::Painter, rect: egui::Rect, accent: egui::Color32, radius: u8) {
    let inset = rect.shrink(1.5);
    painter.rect_stroke(
        inset,
        radius as f32,
        egui::Stroke::new(1.0, accent.gamma_multiply(0.35)),
        egui::StrokeKind::Inside,
    );
}

pub fn hairline(ui: &mut egui::Ui) {
    let rect = ui.available_rect_before_wrap();
    let y = ui.cursor().top();
    ui.painter().hline(
        rect.x_range(),
        y,
        egui::Stroke::new(1.0, KC_DIVIDER.gamma_multiply(0.85)),
    );
    ui.add_space(8.0);
}

pub fn chip(ui: &mut egui::Ui, icon: &str, text: &str, color: egui::Color32) {
    egui::Frame::NONE
        .fill(GRAPHITE_700)
        .corner_radius(egui::CornerRadius::same(RADIUS_SM))
        .stroke(egui::Stroke::new(1.0, STEEL_300))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            if !icon.is_empty() {
                ui.label(egui::RichText::new(icon).color(color));
            }
            ui.label(egui::RichText::new(text).monospace().color(TEXT_HI));
        });
}

pub fn chip_labeled(
    ui: &mut egui::Ui,
    glyph: &str,
    label: &str,
    value: &str,
    color: egui::Color32,
    value_color: egui::Color32,
) {
    egui::Frame::NONE
        .fill(GRAPHITE_700)
        .corner_radius(egui::CornerRadius::same(RADIUS_SM))
        .stroke(egui::Stroke::new(1.0, STEEL_300))
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            if !glyph.is_empty() {
                ui.label(egui::RichText::new(glyph).color(color));
            }
            ui.label(
                egui::RichText::new(label.to_uppercase())
                    .color(TEXT_LOW)
                    .small(),
            );
            ui.label(egui::RichText::new(value).monospace().color(value_color));
        });
}

pub fn compact(value: f64) -> String {
    let v = value.abs();
    if v >= 1.0e9 {
        format!("{:.1}B", value / 1.0e9)
    } else if v >= 1.0e6 {
        format!("{:.1}M", value / 1.0e6)
    } else if v >= 1.0e3 {
        format!("{:.1}K", value / 1.0e3)
    } else {
        format!("{:.0}", value)
    }
}

/// Scale + jitter a widget rect for console motion (call before painting).
#[must_use]
pub fn motion_rect(
    rect: egui::Rect,
    selected: bool,
    hovered: bool,
    time: f64,
    id: u64,
) -> egui::Rect {
    let scale = selection_scale(selected, hovered);
    let center = rect.center();
    let size = rect.size() * scale;
    let mut out = egui::Rect::from_center_size(center, size);
    if hovered {
        out = out.translate(micro_jitter(time, id));
    }
    out
}

/// Frosted-glass panel fill: translucent enough that the 3D scene clearly
/// reads through the panel (true Mica/Liquid-Glass), lighter than the opaque
/// graphite panels so layered depth shows. Alpha kept low on purpose.
pub const GLASS_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(22, 26, 32, 222);
/// Thin, dark rim edge that reads as midnight glass.
pub const GLASS_EDGE: egui::Color32 = egui::Color32::from_rgba_premultiplied(31, 35, 41, 180);

/// Frosted Liquid Glass frame for decks, sidebars, and pill shells.
///
/// Use [`liquid_glass_finish`] *after* drawing the panel content (it paints the
/// gloss sheen, soft inner glow, and colored teal rim that make the panel read
/// as frosted glass rather than a flat fill).
pub fn liquid_glass_frame(margin: egui::Margin, radius: u8) -> egui::Frame {
    egui::Frame::NONE
        .fill(GLASS_FILL)
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, GLASS_EDGE))
        .corner_radius(egui::CornerRadius::same(radius))
        .shadow(floating_shadow())
}

/// Bake the dimensional frosted-glass read onto a panel rect drawn with
/// [`liquid_glass_frame`]: top gloss sheen, layered soft inner glow, a thin
/// light inner highlight, and a subtle colored teal rim. Call once with the
/// panel's `ui.min_rect()` after the content is laid out.
pub fn liquid_glass_finish(painter: &egui::Painter, rect: egui::Rect, radius: u8) {
    gloss_sheen(painter, rect);
    soft_inner_glow(painter, rect, KC_ACCENT, radius);
    // Thin light inner highlight (the lifted glass edge) + a darker lower bevel.
    painter.rect_stroke(
        rect.shrink(1.0),
        radius as f32,
        egui::Stroke::new(1.2, egui::Color32::from_white_alpha(38)),
        egui::StrokeKind::Inside,
    );
    // Colored TEAL rim glow (2-pass, not white) so the panel reads as a lit holo
    // blade — the holocron "colored-glow-not-white" rule.
    rim_glow(painter, rect, KC_ACCENT, radius);
}

/// Draw a block-style Liquid Glass pill (fill + rim + sheen + optional accent bloom).
pub fn liquid_glass_pill(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: u8,
    lit: bool,
    hovered: bool,
) {
    let fill = if lit {
        GLASS_FILL.gamma_multiply(1.22)
    } else if hovered {
        GLASS_FILL.gamma_multiply(1.12)
    } else {
        GLASS_FILL
    };
    painter.rect_filled(rect, radius as f32, fill);
    painter.rect_stroke(
        rect,
        radius as f32,
        egui::Stroke::new(1.0, if lit { KC_ACCENT } else { GLASS_EDGE }),
        egui::StrokeKind::Outside,
    );
    gloss_sheen(painter, rect);
    let inner = rect.shrink(1.5);
    painter.rect_stroke(
        inner,
        radius as f32,
        egui::Stroke::new(1.5, egui::Color32::from_white_alpha(26)),
        egui::StrokeKind::Inside,
    );
    if lit {
        rim_glow(painter, rect, KC_ACCENT, radius);
        inner_glow(painter, rect, KC_ACCENT, radius);
    }
}

pub fn panel_glass_fill(hovered: bool, pressed: bool) -> egui::Color32 {
    if pressed {
        DECK_GLASS.gamma_multiply(1.14)
    } else if hovered {
        DECK_GLASS.gamma_multiply(1.07)
    } else {
        DECK_GLASS
    }
}

pub fn panel_edge_stroke(hovered: bool, focused: bool) -> egui::Stroke {
    if focused {
        egui::Stroke::new(1.2, DECK_ACCENT.gamma_multiply(0.72))
    } else if hovered {
        egui::Stroke::new(1.0, DECK_ACCENT.gamma_multiply(0.44))
    } else {
        egui::Stroke::new(1.0, DECK_BORDER)
    }
}

/// Subtle multi-pass inner glow inset for depth in glass panels and pills.
pub fn soft_inner_glow(
    painter: &egui::Painter,
    rect: egui::Rect,
    color: egui::Color32,
    radius: u8,
) {
    for (i, alpha) in [(1.0_f32, 0.18_f32), (2.7, 0.12), (4.6, 0.08)] {
        painter.rect_stroke(
            rect.shrink(i),
            radius as f32 * 0.9,
            egui::Stroke::new(1.0, color.gamma_multiply(alpha)),
            egui::StrokeKind::Inside,
        );
    }
}

/// Draw a low-cost diagonal specular sweep across `rect` driven by `time`.
pub fn specular_sweep(painter: &egui::Painter, rect: egui::Rect, time: f64, radius: u8) {
    let mut mesh = egui::Mesh::default();
    let speed = 0.28_f64;
    let band = (rect.width() * 0.28).max(20.0);
    let phase = (time as f32 * speed as f32).fract();
    let drift = rect.width() + rect.height() + band * 1.2;
    let x = rect.left() - band * 0.6 + phase * drift;
    let y = rect.top() + rect.height() * 0.28;
    let up = egui::vec2(rect.height() * 0.08, -rect.height() * 0.08);
    let p0 = egui::pos2(x, y) + up;
    let p1 = egui::pos2(x + band, y) + up;
    let p2 = egui::pos2(p1.x + rect.height() * 0.12, p1.y + rect.height());
    let p3 = egui::pos2(p0.x + rect.height() * 0.12, p0.y + rect.height());
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(p0, egui::Color32::from_white_alpha(0));
    mesh.colored_vertex(p1, egui::Color32::from_white_alpha(60));
    mesh.colored_vertex(p2, egui::Color32::from_white_alpha(0));
    mesh.colored_vertex(p3, egui::Color32::from_white_alpha(0));
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
    painter.add(egui::Shape::mesh(mesh));
    painter.rect_stroke(
        rect,
        radius as f32,
        egui::Stroke::new(1.0, DECK_BORDER),
        egui::StrokeKind::Inside,
    );
    panel_finish(painter, rect, radius, false, false);
}

/// Paint a centred icon (PNG when `icon_tex` is `Some`, else the unicode glyph)
/// above a small caption inside `rect`. Shared by the cluster pills + tiles so
/// category and sub-tool blocks render identically.
pub fn paint_cluster_icon_label(
    p: &egui::Painter,
    rect: egui::Rect,
    icon: &str,
    label: &str,
    lit: bool,
    accent: egui::Color32,
    icon_tex: Option<egui::TextureId>,
) {
    let icon_color = if lit { accent } else { DECK_TEXT };
    let icon_at = rect.min + egui::vec2(rect.width() * 0.5, rect.height() * 0.38);
    if let Some(tex) = icon_tex {
        let side = (rect.height() * 0.42).clamp(18.0, 28.0);
        let img_rect = egui::Rect::from_center_size(icon_at, egui::vec2(side, side));
        let tint = if lit {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_white_alpha(220)
        };
        p.image(
            tex,
            img_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            tint,
        );
    } else {
        p.text(
            icon_at,
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(20.0),
            icon_color,
        );
    }
    let label_color = if lit { accent } else { DECK_TEXT_MID };
    let label_at = rect.min + egui::vec2(rect.width() * 0.5, rect.height() * 0.80);
    p.text(
        label_at,
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(10.5),
        label_color,
    );
}

// ===========================================================================
// Reusable Liquid-Glass + Geist + Subtle-Skeuomorphism Widget Primitives
// ===========================================================================

/// Visual variant for [`pill_button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillVariant {
    /// Highlighted primary action: `#7ebab5` 1px rim + subtle translucent teal tint.
    Primary,
    /// Neutral graphite blade with 2-tone bevel.
    Secondary,
    /// Destructive action (`DANGER` rim on hover/active).
    Danger,
    /// Minimal chrome ghost button (borderless until hovered).
    Ghost,
}

/// Visual tone for [`badge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKind {
    Neutral,
    Accent,
    Warning,
    Danger,
    Ok,
}

/// Top-40% subtle liquid-glass sheen (crisp top highlight fading to transparent).
pub fn gloss_sheen_40(painter: &egui::Painter, rect: egui::Rect, radius: u8) {
    let h = (rect.height() * 0.40).min(72.0);
    if h < 2.0 || rect.width() < 2.0 {
        return;
    }
    let _ = radius;
    let gloss = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + h));
    let mut mesh = egui::Mesh::default();
    let c_top = egui::Color32::from_white_alpha(24);
    let c_bot = egui::Color32::TRANSPARENT;
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(gloss.left_top(), c_top);
    mesh.colored_vertex(gloss.right_top(), c_top);
    mesh.colored_vertex(gloss.right_bottom(), c_bot);
    mesh.colored_vertex(gloss.left_bottom(), c_bot);
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Smooth ease-out hover/selection factor (`0.0..=1.0`) backed by [`UiAnimState`]
/// in egui temp memory.
pub fn smooth_hover_factor(ui: &egui::Ui, id: egui::Id, active: bool) -> f32 {
    let dt = ui.input(|i| i.unstable_dt).clamp(0.0, 0.1);
    let mut anim = ui.ctx().data(|d| {
        d.get_temp::<UiAnimState>(id).unwrap_or(UiAnimState {
            current: if active { 1.0 } else { 0.0 },
            target: if active { 1.0 } else { 0.0 },
            half_life_ms: 55.0,
        })
    });
    anim.target = if active { 1.0 } else { 0.0 };
    ease_towards(&mut anim, dt);
    if !anim.is_settled() {
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, anim));
    anim.current.clamp(0.0, 1.0)
}

/// Translucent obsidian glass container with 1px specular top-bevel highlight,
/// subtle dark inner rim, top-40% liquid-glass sheen, and soft drop shadow.
/// Neon `#7ebab5` border appears only when `focused` is true.
pub fn glass_panel<R>(
    ui: &mut egui::Ui,
    margin: egui::Margin,
    focused: bool,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let border_col = if focused {
        NEON.gamma_multiply(0.75)
    } else {
        STEEL_300.gamma_multiply(0.85)
    };
    let frame = egui::Frame::NONE
        .fill(egui::Color32::from_rgba_premultiplied(18, 21, 27, 232))
        .inner_margin(margin)
        .stroke(egui::Stroke::new(1.0, border_col))
        .corner_radius(egui::CornerRadius::same(RADIUS_PANEL))
        .shadow(floating_shadow());
    let inner = frame.show(ui, add_contents);
    let rect = inner.response.rect;
    let p = ui.painter();
    gloss_sheen_40(p, rect, RADIUS_PANEL);
    // Crisp 1px top-bevel specular highlight + dark inner bottom/right rim.
    let inset = rect.shrink(1.0);
    if inset.width() > 6.0 && inset.height() > 6.0 {
        p.hline(
            (inset.left() + 6.0)..=(inset.right() - 6.0),
            inset.top(),
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(28)),
        );
        p.hline(
            (inset.left() + 6.0)..=(inset.right() - 6.0),
            inset.bottom(),
            egui::Stroke::new(1.0, INK_0.gamma_multiply(0.85)),
        );
    }
    if focused {
        inner_glow(p, rect, NEON, RADIUS_PANEL);
    }
    inner
}

/// Uppercase section header with a 2px `#7ebab5` left tick, optional subtitle,
/// and subtle hairline divider.
pub fn section_header(ui: &mut egui::Ui, title: &str, subtitle: Option<&str>) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let (tick_rect, _) = ui.allocate_exact_size(egui::vec2(3.0, 16.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(tick_rect, egui::CornerRadius::same(1), NEON);
        ui.label(
            egui::RichText::new(title.to_uppercase())
                .size(12.5)
                .color(TEXT_HI)
                .strong(),
        );
        if let Some(sub) = subtitle {
            ui.label(egui::RichText::new(sub).size(11.5).color(TEXT_MID));
        }
    });
    ui.add_space(3.0);
    hairline(ui);
    ui.add_space(4.0);
}

/// Key/value readout row with right-aligned tabular monospace value.
pub fn kv_row(ui: &mut egui::Ui, key: &str, value: &str, value_color: Option<egui::Color32>) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(key).size(12.5).color(TEXT_MID));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(value)
                    .font(egui::FontId::new(12.5, FontFamily::Monospace))
                    .color(value_color.unwrap_or(TEXT_HI)),
            );
        });
    });
}

/// Compact uppercase pill badge (e.g. `RESTART REQUIRED`, `CUSTOM`, `FORK`).
pub fn badge(ui: &mut egui::Ui, text: &str, kind: BadgeKind) {
    let (stroke_col, text_col, fill_col) = match kind {
        BadgeKind::Neutral => (STEEL_300, TEXT_MID, GRAPHITE_800),
        BadgeKind::Accent => (
            NEON,
            NEON_HI,
            egui::Color32::from_rgba_premultiplied(18, 34, 36, 220),
        ),
        BadgeKind::Warning => (
            AMBER,
            AMBER_HI,
            egui::Color32::from_rgba_premultiplied(40, 30, 14, 220),
        ),
        BadgeKind::Danger => (
            DANGER,
            DANGER,
            egui::Color32::from_rgba_premultiplied(44, 16, 22, 220),
        ),
        BadgeKind::Ok => (
            OK,
            OK,
            egui::Color32::from_rgba_premultiplied(16, 38, 26, 220),
        ),
    };
    egui::Frame::NONE
        .fill(fill_col)
        .stroke(egui::Stroke::new(1.0, stroke_col.gamma_multiply(0.75)))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text.to_uppercase())
                    .font(egui::FontId::new(10.0, FontFamily::Monospace))
                    .color(text_col)
                    .strong(),
            );
        });
}

/// Beveled obsidian pill/blade button with ease-out hover response.
pub fn pill_button(
    ui: &mut egui::Ui,
    label: &str,
    variant: PillVariant,
    min_size: egui::Vec2,
) -> egui::Response {
    let desired = egui::vec2(
        min_size.x.max(label.len() as f32 * 8.0 + 28.0),
        min_size.y.max(32.0),
    );
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && resp.hovered();
    let focused = enabled && resp.has_focus();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let t = smooth_hover_factor(ui, resp.id.with("hover"), hovered || focused);

    let (base_fill, hover_fill, idle_stroke, hot_stroke, text_col) = match variant {
        PillVariant::Primary => (
            egui::Color32::from_rgba_premultiplied(24, 38, 40, 236),
            egui::Color32::from_rgba_premultiplied(30, 50, 52, 244),
            NEON.gamma_multiply(0.70),
            NEON_HI,
            TEXT_HI,
        ),
        PillVariant::Secondary => (
            GRAPHITE_700,
            GRAPHITE_600,
            STEEL_300,
            NEON.gamma_multiply(0.80),
            TEXT_HI,
        ),
        PillVariant::Danger => (
            egui::Color32::from_rgba_premultiplied(38, 20, 24, 235),
            egui::Color32::from_rgba_premultiplied(54, 24, 30, 245),
            DANGER.gamma_multiply(0.55),
            DANGER,
            if hovered { TEXT_HI } else { DANGER },
        ),
        PillVariant::Ghost => (
            egui::Color32::TRANSPARENT,
            GRAPHITE_800,
            egui::Color32::TRANSPARENT,
            STEEL_400,
            if hovered { TEXT_HI } else { TEXT_MID },
        ),
    };

    let fill = if !enabled {
        GRAPHITE_800
    } else if pressed {
        GRAPHITE_500
    } else {
        lerp_color(base_fill, hover_fill, t)
    };
    let stroke = if !enabled {
        STEEL_300.gamma_multiply(0.45)
    } else {
        lerp_color(idle_stroke, hot_stroke, t)
    };
    let fg = if enabled { text_col } else { TEXT_LOW };

    let p = ui.painter();
    p.rect_filled(rect, egui::CornerRadius::same(RADIUS_BTN), fill);
    if variant != PillVariant::Ghost || hovered || focused {
        gloss_sheen_40(p, rect, RADIUS_BTN);
        blade_frame(p, rect.shrink(0.5), pressed);
    }
    if stroke != egui::Color32::TRANSPARENT {
        p.rect_stroke(
            rect,
            RADIUS_BTN as f32,
            egui::Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
    }
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::new(13.0, FontFamily::Proportional),
        fg,
    );
    resp
}

/// Left navigation rail item with 2px `#7ebab5` active indicator bar and smooth
/// ease-out hover highlight.
pub fn tab_rail_item(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    icon: &str,
    label: &str,
    badge_text: Option<&str>,
    selected: bool,
) -> egui::Response {
    let width = ui.available_width().max(150.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 36.0), egui::Sense::click());
    let t = smooth_hover_factor(
        ui,
        ui.make_persistent_id(id).with("rail"),
        selected || resp.hovered(),
    );
    let p = ui.painter();

    let fill = if selected {
        GRAPHITE_700
    } else {
        lerp_color(egui::Color32::TRANSPARENT, GRAPHITE_800, t)
    };
    p.rect_filled(rect, egui::CornerRadius::same(RADIUS_SM), fill);
    if selected {
        p.rect_stroke(
            rect,
            RADIUS_SM as f32,
            egui::Stroke::new(1.0, NEON.gamma_multiply(0.65)),
            egui::StrokeKind::Inside,
        );
        let bar = egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(2.0, 6.0),
            egui::vec2(2.5, rect.height() - 12.0),
        );
        p.rect_filled(bar, egui::CornerRadius::same(1), NEON);
    }

    let text_col = if selected {
        TEXT_HI
    } else if resp.hovered() {
        TEXT_HI
    } else {
        TEXT_MID
    };
    let icon_col = if selected { NEON } else { TEXT_MID };
    let mut x = rect.left() + 12.0;
    if !icon.is_empty() {
        p.text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            icon,
            egui::FontId::new(13.5, FontFamily::Proportional),
            icon_col,
        );
        x += 20.0;
    }
    p.text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::new(13.5, FontFamily::Proportional),
        text_col,
    );
    if let Some(b) = badge_text {
        p.text(
            egui::pos2(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            b,
            egui::FontId::new(10.5, FontFamily::Monospace),
            if selected { NEON_HI } else { TEXT_LOW },
        );
    }
    resp
}

/// Recessed multi-option segmented control (`Off | Low | Med | High | Ultra`).
/// Active option gets raised bevel + 1px `#7ebab5` border; inactive segments stay
/// calm neutral graphite. Returns `true` when `current` changed.
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    egui::Frame::NONE
        .fill(INK_1)
        .stroke(egui::Stroke::new(1.0, STEEL_300.gamma_multiply(0.7)))
        .corner_radius(egui::CornerRadius::same(RADIUS_SM))
        .inner_margin(egui::Margin::same(3))
        .show(ui, |ui| {
            ui.push_id(id, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for (idx, (val, label)) in options.iter().enumerate() {
                        let active = *current == *val;
                        let w = (label.len() as f32 * 7.2 + 18.0).max(44.0);
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(w, 24.0), egui::Sense::click());
                        let p = ui.painter();
                        let fill = if active {
                            GRAPHITE_700
                        } else if resp.hovered() {
                            GRAPHITE_800
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        p.rect_filled(rect, egui::CornerRadius::same(4), fill);
                        if active {
                            blade_frame(p, rect, false);
                            p.rect_stroke(
                                rect,
                                4.0,
                                egui::Stroke::new(1.0, NEON.gamma_multiply(0.85)),
                                egui::StrokeKind::Inside,
                            );
                        }
                        p.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            *label,
                            egui::FontId::new(11.5, FontFamily::Proportional),
                            if active {
                                TEXT_HI
                            } else if resp.hovered() {
                                TEXT_HI
                            } else {
                                TEXT_MID
                            },
                        );
                        if resp.clicked() && !active {
                            *current = *val;
                            changed = true;
                        }
                        let _ = idx;
                    }
                });
            });
        });
    changed
}

/// Standardized setting row with label, hover description, optional
/// `Restart Required` badge, and a right-aligned [`segmented_control`].
#[allow(clippy::too_many_arguments)]
pub fn setting_row_segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    desc: &str,
    restart_required: bool,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    let row = egui::Frame::NONE
        .fill(GRAPHITE_800.gamma_multiply(0.55))
        .stroke(egui::Stroke::new(1.0, HAIRLINE))
        .corner_radius(egui::CornerRadius::same(RADIUS_SM))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(label).size(13.0).color(TEXT_HI));
                        if restart_required {
                            badge(ui, "RESTART REQUIRED", BadgeKind::Warning);
                        }
                    });
                    if !desc.is_empty() {
                        ui.label(egui::RichText::new(desc).size(11.0).color(TEXT_LOW));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    changed = segmented_control(ui, id, current, options);
                });
            });
        });
    if !desc.is_empty() {
        row.response.on_hover_text(desc);
    }
    changed
}

/// Standardized boolean setting row rendered as an `Off | On` segmented control.
pub fn setting_row_toggle(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    desc: &str,
    restart_required: bool,
    value: &mut bool,
) -> bool {
    setting_row_segmented(
        ui,
        id,
        label,
        desc,
        restart_required,
        value,
        &[(false, "Off"), (true, "On")],
    )
}

/// Standardized `f32` slider setting row with right-aligned `Monospace` numeric
/// readout and hover description.
#[allow(clippy::too_many_arguments)]
pub fn setting_row_slider(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    desc: &str,
    restart_required: bool,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    suffix: &str,
) -> bool {
    let mut changed = false;
    let row = egui::Frame::NONE
        .fill(GRAPHITE_800.gamma_multiply(0.55))
        .stroke(egui::Stroke::new(1.0, HAIRLINE))
        .corner_radius(egui::CornerRadius::same(RADIUS_SM))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.push_id(id, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(label).size(13.0).color(TEXT_HI));
                            if restart_required {
                                badge(ui, "RESTART REQUIRED", BadgeKind::Warning);
                            }
                        });
                        if !desc.is_empty() {
                            ui.label(egui::RichText::new(desc).size(11.0).color(TEXT_LOW));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let formatted = format!("{:.*}", decimals, *value) + suffix;
                        egui::Frame::NONE
                            .fill(INK_1)
                            .stroke(egui::Stroke::new(1.0, STEEL_300.gamma_multiply(0.6)))
                            .corner_radius(egui::CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.set_min_width(64.0);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(formatted)
                                                .font(egui::FontId::new(
                                                    12.5,
                                                    FontFamily::Monospace,
                                                ))
                                                .color(NEON_HI),
                                        );
                                    },
                                );
                            });
                        ui.spacing_mut().slider_width = 160.0;
                        changed = ui
                            .add(egui::Slider::new(value, range).show_value(false))
                            .changed();
                    });
                });
            });
        });
    if !desc.is_empty() {
        row.response.on_hover_text(desc);
    }
    changed
}

/// Standardized `u32` slider setting row with right-aligned `Monospace` readout.
#[allow(clippy::too_many_arguments)]
pub fn setting_row_slider_u32(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    label: &str,
    desc: &str,
    restart_required: bool,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    suffix: &str,
) -> bool {
    let mut changed = false;
    let row = egui::Frame::NONE
        .fill(GRAPHITE_800.gamma_multiply(0.55))
        .stroke(egui::Stroke::new(1.0, HAIRLINE))
        .corner_radius(egui::CornerRadius::same(RADIUS_SM))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.push_id(id, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(label).size(13.0).color(TEXT_HI));
                            if restart_required {
                                badge(ui, "RESTART REQUIRED", BadgeKind::Warning);
                            }
                        });
                        if !desc.is_empty() {
                            ui.label(egui::RichText::new(desc).size(11.0).color(TEXT_LOW));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let formatted = format!("{}{}", *value, suffix);
                        egui::Frame::NONE
                            .fill(INK_1)
                            .stroke(egui::Stroke::new(1.0, STEEL_300.gamma_multiply(0.6)))
                            .corner_radius(egui::CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.set_min_width(64.0);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(formatted)
                                                .font(egui::FontId::new(
                                                    12.5,
                                                    FontFamily::Monospace,
                                                ))
                                                .color(NEON_HI),
                                        );
                                    },
                                );
                            });
                        ui.spacing_mut().slider_width = 160.0;
                        changed = ui
                            .add(egui::Slider::new(value, range).show_value(false))
                            .changed();
                    });
                });
            });
        });
    if !desc.is_empty() {
        row.response.on_hover_text(desc);
    }
    changed
}

fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { ((x as f32) + (y as f32 - x as f32) * t).round() as u8 };
    egui::Color32::from_rgba_premultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_number_formatting() {
        assert_eq!(compact(0.0), "0");
        assert_eq!(compact(12_300.0), "12.3K");
    }

    #[test]
    fn keycap_ramp_is_ordered() {
        let lum = |c: egui::Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(lum(KC_BG) < lum(KC_BG_ALT));
        assert!(lum(KC_BG_ALT) < lum(KC_BG_SOFT));
        assert!(lum(KC_BG_SOFT) < lum(KC_BG_ELV));
        assert!(lum(KC_BG_ELV) < lum(KC_SLATE));
    }

    #[test]
    fn no_accent_used_as_widget_bg_fill() {
        let mut v = egui::Visuals::dark();
        apply_widget_visuals(&mut v, egui::CornerRadius::same(RADIUS));
        let graphite = [
            GRAPHITE_500,
            GRAPHITE_600,
            GRAPHITE_700,
            GRAPHITE_800,
            GRAPHITE_900,
        ];
        for fill in [
            v.widgets.inactive.bg_fill,
            v.widgets.hovered.bg_fill,
            v.widgets.active.bg_fill,
        ] {
            assert_ne!(fill, NEON);
            assert!(graphite.contains(&fill));
        }
        assert_eq!(v.widgets.active.bg_stroke.color, NEON);
    }

    #[test]
    fn legacy_aliases_and_deck_tokens() {
        assert_eq!(ACCENT, KC_ACCENT);
        assert_eq!(DECK_AMBER, KC_ACCENT);
        assert_eq!(PANEL_FILL, GRAPHITE_900);
        assert_eq!(HOLO_CORE, HOLO_CYAN);
        assert_eq!(DECK_BG, KC_BG);
    }

    #[test]
    fn ease_out_cubic_endpoints() {
        assert!((ease_out_cubic(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn ease_towards_converges_to_target() {
        let mut s = UiAnimState {
            current: 0.0,
            target: 1.0,
            half_life_ms: 90.0,
        };
        // 30fps for ~1 second; should be within 1% of target.
        for _ in 0..30 {
            ease_towards(&mut s, 1.0 / 30.0);
        }
        assert!(
            (s.current - 1.0).abs() < 0.01,
            "did not converge: {}",
            s.current
        );
    }

    #[test]
    fn ease_towards_handles_zero_half_life() {
        let mut s = UiAnimState {
            current: 0.0,
            target: 1.0,
            half_life_ms: 0.0,
        };
        ease_towards(&mut s, 0.016);
        assert_eq!(s.current, 1.0);
    }

    #[test]
    fn ease_towards_handles_negative_dt() {
        let mut s = UiAnimState {
            current: 0.0,
            target: 1.0,
            half_life_ms: 90.0,
        };
        ease_towards(&mut s, -1.0);
        // Negative dt: treated as zero; current should not move.
        assert_eq!(s.current, 0.0);
    }

    #[test]
    fn set_open_resets_current_when_transitioning_to_open() {
        let mut s = UiAnimState {
            current: 0.8,
            target: 0.8,
            half_life_ms: 90.0,
        };
        s.set_open(true);
        assert_eq!(s.target, 1.0);
        assert_eq!(s.current, 0.0, "closed→open must restart from 0");
    }

    #[test]
    fn set_open_does_not_reset_when_closing() {
        let mut s = UiAnimState {
            current: 0.8,
            target: 0.8,
            half_life_ms: 90.0,
        };
        s.set_open(false);
        assert_eq!(s.target, 0.0);
        assert_eq!(s.current, 0.8, "closing should ease from current, not jump");
    }

    #[test]
    fn rim_palette_focused_is_brighter_than_hover() {
        let accent = KC_ACCENT;
        let f = rim_palette(accent, true);
        let h = rim_palette(accent, false);
        let luma = |c: egui::Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(
            luma(f.outer) > luma(h.outer),
            "focused outer should be brighter"
        );
        assert!(
            luma(f.inner) > luma(h.inner) || f.inner == KC_ACCENT,
            "focused inner lights up"
        );
    }

    #[test]
    fn rim_palette_idle_is_dimmest() {
        let accent = KC_ACCENT;
        let h = rim_palette(accent, false);
        let luma = |c: egui::Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(luma(h.outer) < luma(rim_palette(accent, true).outer));
    }

    // ── banner_alpha (outcome / game-over entrance + hold + exit) ──────────

    #[test]
    fn banner_alpha_is_zero_before_lifetime_starts() {
        // Negative ages (clock skew, paused menu) and zero should clamp to 0.
        assert_eq!(banner_alpha(0.0), 0.0);
        assert_eq!(banner_alpha(-0.5), 0.0);
    }

    #[test]
    fn banner_alpha_smoothstep_inflection_at_midpoint() {
        // At half the fade-in window, smoothstep produces exactly 0.5.
        let half = BANNER_FADE_IN_SECS * 0.5;
        let actual = banner_alpha(half);
        assert!((actual - 0.5).abs() < 0.01, "expected ~0.5, got {}", actual);
    }

    #[test]
    fn banner_alpha_is_strictly_monotonic_in_fade_in_window() {
        // Sample at 5 points across the fade-in window; each should be >= the previous.
        let mut prev = banner_alpha(0.05);
        for i in 1..5 {
            let t = BANNER_FADE_IN_SECS * (i as f32) / 5.0;
            let cur = banner_alpha(t);
            assert!(
                cur >= prev,
                "non-monotonic at t={}: prev={}, cur={}",
                t,
                prev,
                cur
            );
            prev = cur;
        }
        assert_eq!(banner_alpha(BANNER_FADE_IN_SECS), 1.0);
    }

    #[test]
    fn banner_alpha_holds_one_through_steady_state() {
        // Anywhere from end-of-fade-in through end-of-hold returns exactly 1.0.
        let mid_hold = BANNER_FADE_IN_SECS + BANNER_HOLD_SECS * 0.5;
        let end_hold = BANNER_FADE_IN_SECS + BANNER_HOLD_SECS - 0.001;
        assert_eq!(banner_alpha(mid_hold), 1.0);
        assert_eq!(banner_alpha(end_hold), 1.0);
    }

    #[test]
    fn banner_alpha_fades_smoothly_during_last_second() {
        // Linear 1.0 -> 0.0 over BANNER_FADE_OUT_SECS.
        let mid_fade = BANNER_FADE_IN_SECS + BANNER_HOLD_SECS + BANNER_FADE_OUT_SECS * 0.5;
        let mid = banner_alpha(mid_fade);
        assert!(
            (mid - 0.5).abs() < 0.01,
            "expected ~0.5 mid fade-out, got {}",
            mid
        );
        // End of lifetime -> 0.0.
        let just_before_end = BANNER_LIFETIME_SECS - 0.001;
        assert!(banner_alpha(just_before_end) < 0.01);
        assert_eq!(banner_alpha(BANNER_LIFETIME_SECS), 0.0);
    }

    #[test]
    fn banner_alpha_total_lifetime_is_consistent() {
        // BANNER_LIFETIME_SECS must equal the sum of its parts.
        assert!(
            (BANNER_LIFETIME_SECS
                - (BANNER_FADE_IN_SECS + BANNER_HOLD_SECS + BANNER_FADE_OUT_SECS))
                .abs()
                < f32::EPSILON
        );
    }

    // Note: fade_color helper kept for future use. It produces a Color32 whose
    // internal (premultiplied) alpha is base.a() as_alpha * input_alpha. Direct
    // assertions on r/g/b require uniform-alpha input colors because of egui's
    // premultiplied internal representation, so dedicated tests are omitted
    // until a real caller exercises the helper.

    #[test]
    fn ensure_theme_applied_sets_flag_once_and_preserves_visuals() {
        let ctx = egui::Context::default();
        assert!(!ctx.data(|d| d.get_temp::<bool>(theme_applied_id()).unwrap_or(false)));
        ensure_theme_applied(&ctx);
        assert!(ctx.data(|d| d.get_temp::<bool>(theme_applied_id()).unwrap_or(false)));
        assert_eq!(ctx.style().visuals.panel_fill, GRAPHITE_900);
        assert_eq!(ctx.style().visuals.selection.stroke.color, NEON);
        // Second call is a no-op and does not reset custom style tweaks if flag is set.
        ensure_theme_applied(&ctx);
        assert!(ctx.data(|d| d.get_temp::<bool>(theme_applied_id()).unwrap_or(false)));
    }

    #[test]
    fn graphite_10_step_ramp_is_monotone_and_neon_is_signal_only() {
        let lum = |c: egui::Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(lum(INK_0) < lum(INK_1));
        assert!(lum(INK_1) < lum(GRAPHITE_800));
        assert!(lum(GRAPHITE_800) < lum(GRAPHITE_900));
        assert!(lum(GRAPHITE_900) < lum(GRAPHITE_500));
        assert!(lum(GRAPHITE_500) < lum(GRAPHITE_600));
        assert!(lum(GRAPHITE_600) < lum(GRAPHITE_700));
        assert_eq!(NEON, egui::Color32::from_rgb(126, 186, 181));
    }
}
