//! Deterministic multi-engine terrain generation, composite seeds, and OSM heightmap adapter.
//!
//! Shared by both the 3D heightmap client (`terrain.rs` / `new_world_ui.rs`) and
//! the chunked voxel streaming worldgen (`HeightFieldGen`).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Length of the base (geological) segment of a composite seed.
pub const SEED_BASE_LEN: usize = 8;
/// Length of the settings-derived tail segment of a composite seed.
pub const SEED_TAIL_LEN: usize = 6;
/// `36^8` — modulus for 8-character base36 seed bases.
pub const BASE36_BASE_MOD: u64 = 2_821_109_907_456;
/// `36^6` — modulus for 6-character base36 settings tails.
pub const BASE36_TAIL_MOD: u64 = 2_176_782_336;

/// Biome IDs shared across 2D minimap previews, 3D vertex coloring, and decorations.
pub const BIOME_DEEP_OCEAN: u8 = 0;
pub const BIOME_SHALLOW_OCEAN: u8 = 1;
pub const BIOME_BEACH: u8 = 2;
pub const BIOME_DESERT: u8 = 3;
pub const BIOME_SAVANNA: u8 = 4;
pub const BIOME_GRASSLAND: u8 = 5;
pub const BIOME_FOREST: u8 = 6;
pub const BIOME_TAIGA: u8 = 7;
pub const BIOME_TUNDRA: u8 = 8;
pub const BIOME_ROCK: u8 = 9;
pub const BIOME_SNOW: u8 = 10;
pub const BIOME_RIVER: u8 = 11;

/// Macro terrain engine style combining CSM-like continental geology, WorldBox-like
/// island/fantasy shaping, and optional local OSM heightmap ingestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum WorldEngineStyle {
    /// Tectonic plates, continental shelves, mountain belts, and river basins.
    #[default]
    RealisticContinents,
    /// Multi-island clusters, lagoons, volcanic peaks, and navigable straits.
    FantasyArchipelago,
    /// Single vast supercontinent ringed by deep ocean with an inland sea.
    Pangaea,
    /// Elevated plateaus, terraced canyons, alpine ridges, and basin lakes.
    HighlandBasins,
    /// Elevation grid imported from a local OSM/DEM heightmap file.
    OsmImport,
}

impl WorldEngineStyle {
    pub const ALL: [Self; 5] = [
        Self::RealisticContinents,
        Self::FantasyArchipelago,
        Self::Pangaea,
        Self::HighlandBasins,
        Self::OsmImport,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::RealisticContinents => 0,
            Self::FantasyArchipelago => 1,
            Self::Pangaea => 2,
            Self::HighlandBasins => 3,
            Self::OsmImport => 4,
        }
    }

    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index % 5 {
            0 => Self::RealisticContinents,
            1 => Self::FantasyArchipelago,
            2 => Self::Pangaea,
            3 => Self::HighlandBasins,
            _ => Self::OsmImport,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RealisticContinents => "Realistic Continents (CSM-style)",
            Self::FantasyArchipelago => "Fantasy Archipelago (WorldBox-style)",
            Self::Pangaea => "Pangaea",
            Self::HighlandBasins => "Highland Basins",
            Self::OsmImport => "Real Place (OSM Import)",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::RealisticContinents => {
                "Tectonic continents, coastal shelves, mountain belts, and natural river valleys."
            }
            Self::FantasyArchipelago => {
                "Sculpted island chains, shallow lagoons, volcanic peaks, and open sea straits."
            }
            Self::Pangaea => {
                "One sweeping supercontinent with a central mountain spine and inland sea."
            }
            Self::HighlandBasins => {
                "Elevated plateaus, terraced canyonlands, alpine ridges, and basin lakes."
            }
            Self::OsmImport => {
                "Samples a local elevation grid (PGM or CSV/whitespace matrix) with zero network access."
            }
        }
    }
}

/// Plain-language climate preset controlling temperature, moisture, and biome spread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ClimatePreset {
    #[default]
    BalancedTemperate,
    AridCanyon,
    FrozenTundra,
    LushTropical,
    DiverseExtremes,
}

impl ClimatePreset {
    pub const ALL: [Self; 5] = [
        Self::BalancedTemperate,
        Self::AridCanyon,
        Self::FrozenTundra,
        Self::LushTropical,
        Self::DiverseExtremes,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::BalancedTemperate => 0,
            Self::AridCanyon => 1,
            Self::FrozenTundra => 2,
            Self::LushTropical => 3,
            Self::DiverseExtremes => 4,
        }
    }

    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index % 5 {
            0 => Self::BalancedTemperate,
            1 => Self::AridCanyon,
            2 => Self::FrozenTundra,
            3 => Self::LushTropical,
            _ => Self::DiverseExtremes,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::BalancedTemperate => "Balanced Temperate",
            Self::AridCanyon => "Arid & Canyon",
            Self::FrozenTundra => "Frozen Tundra",
            Self::LushTropical => "Lush Tropical",
            Self::DiverseExtremes => "Diverse Extremes",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::BalancedTemperate => {
                "Earth-like mix of temperate forests, fertile grasslands, warm coasts, and snowy peaks."
            }
            Self::AridCanyon => {
                "Hot sun-baked deserts, dry savannas, canyon plateaus, and precious river oases."
            }
            Self::FrozenTundra => {
                "Cold northern latitudes with glacial peaks, boreal taiga, and wide tundra."
            }
            Self::LushTropical => {
                "Warm equatorial climate with dense rainforests, humid wetlands, and emerald coasts."
            }
            Self::DiverseExtremes => {
                "Amplified temperature and rain-shadow gradients from scorching dunes to glaciers."
            }
        }
    }

    #[must_use]
    pub const fn temp_offset(self) -> f32 {
        match self {
            Self::BalancedTemperate => 0.0,
            Self::AridCanyon => 0.22,
            Self::FrozenTundra => -0.28,
            Self::LushTropical => 0.22,
            Self::DiverseExtremes => 0.0,
        }
    }

    #[must_use]
    pub const fn moisture_offset(self) -> f32 {
        match self {
            Self::BalancedTemperate => 0.02,
            Self::AridCanyon => -0.24,
            Self::FrozenTundra => 0.0,
            Self::LushTropical => 0.26,
            Self::DiverseExtremes => 0.0,
        }
    }

    #[must_use]
    pub const fn contrast(self) -> f32 {
        match self {
            Self::DiverseExtremes => 1.45,
            _ => 1.0,
        }
    }
}

/// World physical footprint presets from 2 km to 16 km across.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum WorldSizePreset {
    Small,
    #[default]
    Medium,
    Large,
    Huge,
}

impl WorldSizePreset {
    pub const ALL: [Self; 4] = [Self::Small, Self::Medium, Self::Large, Self::Huge];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Small => 0,
            Self::Medium => 1,
            Self::Large => 2,
            Self::Huge => 3,
        }
    }

    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index % 4 {
            0 => Self::Small,
            1 => Self::Medium,
            2 => Self::Large,
            _ => Self::Huge,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Small => "Small (2 km \u{00d7} 2 km)",
            Self::Medium => "Medium (4 km \u{00d7} 4 km)",
            Self::Large => "Large (8 km \u{00d7} 8 km)",
            Self::Huge => "Huge (16 km \u{00d7} 16 km)",
        }
    }

    #[must_use]
    pub const fn extent_m(self) -> f32 {
        match self {
            Self::Small => 2_048.0,
            Self::Medium => 4_096.0,
            Self::Large => 8_192.0,
            Self::Huge => 16_384.0,
        }
    }

    /// Heightfield sample grid per axis for full world generation.
    #[must_use]
    pub const fn grid_res(self) -> usize {
        match self {
            Self::Small => 256,
            Self::Medium => 384,
            Self::Large => 512,
            Self::Huge => 512,
        }
    }

    /// Number of terrain mesh chunks per axis (`chunk_grid * chunk_grid` total chunks).
    #[must_use]
    pub const fn chunk_grid(self) -> usize {
        match self {
            Self::Small => 8,
            Self::Medium => 16,
            Self::Large => 16,
            Self::Huge => 24,
        }
    }

    #[must_use]
    pub fn detail_label(self) -> String {
        let km = (self.extent_m() / 1000.0).round() as u32;
        let cg = self.chunk_grid();
        let total = cg * cg;
        let voxel_chunks_per_side = (self.extent_m() / 64.0).round() as u32;
        format!(
            "{km} km \u{00d7} {km} km \u{00b7} {total} terrain chunks ({cg}\u{00d7}{cg}) \u{00b7} {} voxel sectors",
            voxel_chunks_per_side * voxel_chunks_per_side
        )
    }
}

/// Starting historical era for new civilizations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum StartingEra {
    Prehistoric,
    #[default]
    Ancient,
    Classical,
    Medieval,
    Industrial,
    Modern,
}

impl StartingEra {
    pub const ALL: [Self; 6] = [
        Self::Prehistoric,
        Self::Ancient,
        Self::Classical,
        Self::Medieval,
        Self::Industrial,
        Self::Modern,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Prehistoric => 0,
            Self::Ancient => 1,
            Self::Classical => 2,
            Self::Medieval => 3,
            Self::Industrial => 4,
            Self::Modern => 5,
        }
    }

    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index % 6 {
            0 => Self::Prehistoric,
            1 => Self::Ancient,
            2 => Self::Classical,
            3 => Self::Medieval,
            4 => Self::Industrial,
            _ => Self::Modern,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Prehistoric => "Prehistoric",
            Self::Ancient => "Ancient",
            Self::Classical => "Classical",
            Self::Medieval => "Medieval",
            Self::Industrial => "Industrial",
            Self::Modern => "Modern",
        }
    }
}

/// Clean-room universe theme / palette / naming profile.
///
/// Keeps the general procedural worldgen engine underneath with zero copyrighted assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum UniverseTheme {
    /// Original emergent civilizations sandbox (default).
    #[default]
    TrueEmergence,
    /// Earth-like history and OSM-ready real-world geography.
    RealWorld,
    /// Galactic frontier theme (MVP eras: Clone Wars 22-19 BBY & Rebellion 0-4 ABY;
    /// Old Republic -> New Republic planned as future range).
    StarWars,
    /// City Age / Collapse orbital frontier theme.
    Destiny,
    /// Frontier wasteland and corporate-raider badlands theme.
    Borderlands,
    /// Desert imperium, spice-route guilds, and arid houses theme.
    Dune,
    /// High-density neo-metropolis and megacorp sprawl theme.
    Cyberpunk,
}

impl UniverseTheme {
    pub const ALL: [Self; 7] = [
        Self::TrueEmergence,
        Self::RealWorld,
        Self::StarWars,
        Self::Destiny,
        Self::Borderlands,
        Self::Dune,
        Self::Cyberpunk,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::TrueEmergence => 0,
            Self::RealWorld => 1,
            Self::StarWars => 2,
            Self::Destiny => 3,
            Self::Borderlands => 4,
            Self::Dune => 5,
            Self::Cyberpunk => 6,
        }
    }

    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index % 7 {
            0 => Self::TrueEmergence,
            1 => Self::RealWorld,
            2 => Self::StarWars,
            3 => Self::Destiny,
            4 => Self::Borderlands,
            5 => Self::Dune,
            _ => Self::Cyberpunk,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TrueEmergence => "True Emergence",
            Self::RealWorld => "Real World",
            Self::StarWars => "Star Wars",
            Self::Destiny => "Destiny",
            Self::Borderlands => "Borderlands",
            Self::Dune => "Dune / Desert Imperium",
            Self::Cyberpunk => "Cyberpunk / Neo-Metropolis",
        }
    }

    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::TrueEmergence => {
                "Default emergent sandbox: organic civilizations, cultures, and tech evolution."
            }
            Self::RealWorld => {
                "Earth-like naming and historical pacing; pairs naturally with Real Place (OSM)."
            }
            Self::StarWars => {
                "Galactic frontier profile. MVP eras: Clone Wars (22-19 BBY) & Rebellion (0-4 ABY). Future range: Old Republic -> New Republic."
            }
            Self::Destiny => {
                "City Age & Collapse frontier profile with bastion settlements and wild zones."
            }
            Self::Borderlands => {
                "Frontier Wasteland profile with arid canyons, scrappy outposts, and vault-era factions."
            }
            Self::Dune => {
                "Desert Imperium profile with arid dunes, water-scarce basins, and noble houses."
            }
            Self::Cyberpunk => {
                "Neo-Metropolis profile with dense urban corridors and competing syndicates."
            }
        }
    }

    /// Inclusive `(min_year, max_year)` supported by this theme's Start Year slider.
    #[must_use]
    pub const fn year_range(self) -> (i32, i32) {
        match self {
            Self::TrueEmergence | Self::RealWorld => (-10_000, 2500),
            Self::StarWars => (-22, 4),
            Self::Destiny => (2014, 3000),
            Self::Borderlands => (2800, 3200),
            Self::Dune => (10_100, 10_500),
            Self::Cyberpunk => (2020, 2099),
        }
    }

    /// Default Start Year when switching to this theme.
    #[must_use]
    pub const fn default_year(self) -> i32 {
        match self {
            Self::TrueEmergence => -4000,
            Self::RealWorld => 1900,
            Self::StarWars => -22,
            Self::Destiny => 2700,
            Self::Borderlands => 2860,
            Self::Dune => 10_191,
            Self::Cyberpunk => 2077,
        }
    }

    /// Format a year according to the theme's calendar convention.
    #[must_use]
    pub fn format_year(self, year: i32) -> String {
        match self {
            Self::TrueEmergence | Self::RealWorld => {
                if year < 0 {
                    format!("{} BCE", year.unsigned_abs())
                } else {
                    format!("{year} CE")
                }
            }
            Self::StarWars => {
                if year < 0 {
                    format!("{} BBY", year.unsigned_abs())
                } else {
                    format!("{year} ABY")
                }
            }
            Self::Destiny | Self::Cyberpunk => format!("{year} CE"),
            Self::Borderlands => format!("{year} FY"),
            Self::Dune => format!("{year} AG"),
        }
    }
}

/// Complete user-facing world generation specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldGenSpec {
    pub seed_base: u64,
    pub universe_theme: UniverseTheme,
    pub start_year: i32,
    pub world_style: WorldEngineStyle,
    pub climate: ClimatePreset,
    pub world_size: WorldSizePreset,
    pub sea_level: f32,
    pub erosion_strength: f32,
    pub civ_count: u32,
    pub starting_era: StartingEra,
    pub resource_richness: f32,
    pub player_faction: u32,
}

impl Default for WorldGenSpec {
    fn default() -> Self {
        Self {
            seed_base: 0xC1F1_5EED_D3AD_BEEF % BASE36_BASE_MOD,
            universe_theme: UniverseTheme::TrueEmergence,
            start_year: UniverseTheme::TrueEmergence.default_year(),
            world_style: WorldEngineStyle::RealisticContinents,
            climate: ClimatePreset::BalancedTemperate,
            world_size: WorldSizePreset::Medium,
            sea_level: 0.36,
            erosion_strength: 0.65,
            civ_count: 4,
            starting_era: StartingEra::Ancient,
            resource_richness: 1.0,
            player_faction: 0,
        }
    }
}

/// Two-part deterministic world seed (`BASE-TAIL`).
///
/// - `base` (8 base36 chars) encodes the core geological start seed.
/// - `tail` (6 base36 chars) deterministically hashes the chosen world settings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CompositeSeed {
    pub base_value: u64,
    pub tail_value: u64,
    pub base_code: String,
    pub tail_code: String,
}

/// Result of parsing a user-entered `BASE` or `BASE-TAIL` seed string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCompositeSeed {
    pub composite: CompositeSeed,
    pub pasted_tail: Option<String>,
    pub tail_matches_settings: Option<bool>,
}

impl CompositeSeed {
    /// Construct a composite seed from a `WorldGenSpec`.
    #[must_use]
    pub fn from_spec(spec: &WorldGenSpec) -> Self {
        let base_value = spec.seed_base % BASE36_BASE_MOD;
        let tail_value = compute_settings_tail(spec);
        Self {
            base_value,
            tail_value,
            base_code: encode_base36(base_value, SEED_BASE_LEN),
            tail_code: encode_base36(tail_value, SEED_TAIL_LEN),
        }
    }

    /// Parse either `BASE` or `BASE-TAIL` against the current settings.
    #[must_use]
    pub fn parse_with_spec(input: &str, spec: &WorldGenSpec) -> ParsedCompositeSeed {
        let trimmed = input.trim();
        let (raw_base, raw_tail) = match trimmed.split_once('-') {
            Some((b, t)) => (b.trim(), Some(t.trim())),
            None => (trimmed, None),
        };

        let base_value = if raw_base.is_empty() {
            spec.seed_base % BASE36_BASE_MOD
        } else if raw_base.len() <= SEED_BASE_LEN
            && raw_base.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            decode_base36(raw_base).unwrap_or_else(|| fnv1a_hash_str(raw_base)) % BASE36_BASE_MOD
        } else {
            fnv1a_hash_str(raw_base) % BASE36_BASE_MOD
        };

        let tail_value = compute_settings_tail(spec);
        let tail_code = encode_base36(tail_value, SEED_TAIL_LEN);
        let pasted_tail = raw_tail
            .filter(|t| !t.is_empty())
            .map(|t| t.to_ascii_uppercase());
        let tail_matches_settings = pasted_tail.as_ref().map(|t| t == &tail_code);

        let composite = Self {
            base_value,
            tail_value,
            base_code: encode_base36(base_value, SEED_BASE_LEN),
            tail_code,
        };
        ParsedCompositeSeed {
            composite,
            pasted_tail,
            tail_matches_settings,
        }
    }

    /// Generate a fresh geological base value from arbitrary entropy.
    #[must_use]
    pub fn randomize_base(entropy: u64) -> u64 {
        splitmix64(entropy ^ 0x9E37_79B9_7F4A_7C15) % BASE36_BASE_MOD
    }

    /// Formatted `BASE-TAIL` seed string.
    #[must_use]
    pub fn formatted(&self) -> String {
        format!("{}-{}", self.base_code, self.tail_code)
    }

    /// Combined non-zero 64-bit worldgen seed mixing both `base` and `tail`.
    #[must_use]
    pub fn effective_seed(&self) -> u64 {
        let mixed = splitmix64(
            self.base_value.wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ self.tail_value.rotate_left(23)
                ^ 0xC1F1_5EED_D3AD_BEEF,
        );
        if mixed == 0 {
            1
        } else {
            mixed
        }
    }
}

impl fmt::Display for CompositeSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.base_code, self.tail_code)
    }
}

/// Deterministic 6-char base36 hash of all non-base world settings.
#[must_use]
pub fn compute_settings_tail(spec: &WorldGenSpec) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0100_0000_01B3);
        }
    };
    feed(&mut h, &[spec.world_style.index() as u8]);
    feed(&mut h, &[spec.climate.index() as u8]);
    feed(&mut h, &[spec.world_size.index() as u8]);
    let sea_q = (spec.sea_level.clamp(0.0, 1.0) * 1000.0).round() as u32;
    let erosion_q = (spec.erosion_strength.clamp(0.0, 1.0) * 1000.0).round() as u32;
    let res_q = (spec.resource_richness.clamp(0.0, 10.0) * 1000.0).round() as u32;
    feed(&mut h, &sea_q.to_le_bytes());
    feed(&mut h, &erosion_q.to_le_bytes());
    feed(&mut h, &spec.civ_count.to_le_bytes());
    feed(&mut h, &[spec.starting_era.index() as u8]);
    feed(&mut h, &res_q.to_le_bytes());
    feed(&mut h, &[spec.universe_theme.index() as u8]);
    feed(&mut h, &spec.start_year.to_le_bytes());
    splitmix64(h) % BASE36_TAIL_MOD
}

#[must_use]
pub fn encode_base36(mut value: u64, width: usize) -> String {
    const ALPHABET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut chars = vec![b'0'; width];
    for idx in (0..width).rev() {
        chars[idx] = ALPHABET[(value % 36) as usize];
        value /= 36;
    }
    String::from_utf8(chars).expect("base36 ASCII")
}

#[must_use]
pub fn decode_base36(s: &str) -> Option<u64> {
    let mut acc: u64 = 0;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    for b in trimmed.bytes() {
        let digit = match b {
            b'0'..=b'9' => u64::from(b - b'0'),
            b'a'..=b'z' => u64::from(b - b'a' + 10),
            b'A'..=b'Z' => u64::from(b - b'A' + 10),
            _ => return None,
        };
        acc = acc.checked_mul(36)?.checked_add(digit)?;
    }
    Some(acc)
}

fn fnv1a_hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01B3);
    }
    splitmix64(h)
}

#[inline]
#[must_use]
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Pluggable elevation provider for procedural and local OSM/DEM terrain sources.
pub trait TerrainSource: Send + Sync {
    /// Sample normalized elevation in `[0.0, 1.0]` at normalized map coords `nx, nz in [0.0, 1.0]`.
    fn sample_normalized(&self, nx: f32, nz: f32) -> f32;

    /// Human-readable source description.
    fn source_name(&self) -> &str;
}

/// Local heightmap / OSM-derived elevation grid adapter (zero network dependency).
#[derive(Debug, Clone, PartialEq)]
pub struct OsmHeightmapSource {
    pub width: usize,
    pub height: usize,
    pub elevations: Vec<f32>,
    pub source_name: String,
}

impl OsmHeightmapSource {
    /// Build from an already-normalized `0.0..=1.0` row-major elevation grid.
    pub fn from_grid(
        width: usize,
        height: usize,
        elevations: Vec<f32>,
        source_name: impl Into<String>,
    ) -> Result<Self, String> {
        if width < 2 || height < 2 {
            return Err("OSM heightmap grid must be at least 2x2.".to_string());
        }
        let expected = width
            .checked_mul(height)
            .ok_or_else(|| "OSM heightmap dimensions overflow.".to_string())?;
        if elevations.len() != expected {
            return Err(format!(
                "OSM heightmap length {} does not match {}x{}.",
                elevations.len(),
                width,
                height
            ));
        }
        let cleaned = elevations
            .into_iter()
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .collect();
        Ok(Self {
            width,
            height,
            elevations: cleaned,
            source_name: source_name.into(),
        })
    }

    /// Decode ASCII (`P2`) or binary (`P5`) PGM elevation files natively.
    pub fn from_pgm_bytes(bytes: &[u8], source_name: impl Into<String>) -> Result<Self, String> {
        let mut idx = 0usize;
        // Netpbm whitespace: TAB(0x09) LF(0x0A) VT(0x0B) FF(0x0C) CR(0x0D) SPACE(0x20).
        let is_pgm_ws = |b: u8| matches!(b, 0x09..=0x0D | 0x20);
        let skip_ws_and_comments = |data: &[u8], pos: &mut usize| {
            while *pos < data.len() {
                let b = data[*pos];
                if is_pgm_ws(b) {
                    *pos += 1;
                } else if b == b'#' {
                    // A PGM comment runs to end of line, including embedded spaces.
                    // Stop at CR or LF; the whitespace branch below consumes CRLF.
                    while *pos < data.len() && data[*pos] != b'\n' && data[*pos] != b'\r' {
                        *pos += 1;
                    }
                } else {
                    break;
                }
            }
        };
        let next_token = |data: &[u8], pos: &mut usize| -> Option<String> {
            skip_ws_and_comments(data, pos);
            let start = *pos;
            while *pos < data.len() && !is_pgm_ws(data[*pos]) && data[*pos] != b'#' {
                *pos += 1;
            }
            if start == *pos {
                None
            } else {
                Some(String::from_utf8_lossy(&data[start..*pos]).into_owned())
            }
        };

        let magic = next_token(bytes, &mut idx).ok_or_else(|| "Empty PGM file.".to_string())?;
        if magic != "P2" && magic != "P5" {
            return Err(format!(
                "Unsupported PGM magic '{magic}' (expected P2 or P5)."
            ));
        }
        let w: usize = next_token(bytes, &mut idx)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "Invalid PGM width.".to_string())?;
        let h: usize = next_token(bytes, &mut idx)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "Invalid PGM height.".to_string())?;
        let maxval: usize = next_token(bytes, &mut idx)
            .and_then(|s| s.parse().ok())
            .filter(|&v| v > 0)
            .ok_or_else(|| "Invalid PGM maxval.".to_string())?;

        let sample_count = w
            .checked_mul(h)
            .ok_or_else(|| "PGM dimensions overflow.".to_string())?;
        // Validate payload size before allocating: a tiny untrusted file with a
        // huge header must not request a huge Vec. P2 needs at least one byte
        // per token; P5 needs one byte per cell, or two when maxval > 255.
        let expected_bytes = sample_count
            .checked_mul(if magic == "P2" {
                1
            } else if maxval > 255 {
                2
            } else {
                1
            })
            .ok_or_else(|| "PGM payload size overflow.".to_string())?;
        if magic == "P5" {
            // Next token left the first separator byte unconsumed. Consume one
            // separator byte, then a trailing LF for CRLF, so a whitespace-valued
            // first pixel is preserved.
            if idx < bytes.len() && is_pgm_ws(bytes[idx]) {
                idx += 1;
                if idx < bytes.len() && bytes[idx] == b'\n' {
                    idx += 1;
                }
            }
        }
        if bytes.len().saturating_sub(idx) < expected_bytes {
            return Err(if magic == "P2" {
                "Truncated ASCII PGM data.".to_string()
            } else {
                "Truncated binary PGM payload.".to_string()
            });
        }
        let mut elevations = Vec::with_capacity(sample_count);
        if magic == "P2" {
            for _ in 0..sample_count {
                let val: f32 = next_token(bytes, &mut idx)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| "Truncated ASCII PGM data.".to_string())?;
                elevations.push((val / maxval as f32).clamp(0.0, 1.0));
            }
        } else {
            if maxval > 255 {
                for i in 0..sample_count {
                    let hi = u16::from(bytes[idx + i * 2]);
                    let lo = u16::from(bytes[idx + i * 2 + 1]);
                    let val = f32::from((hi << 8) | lo);
                    elevations.push((val / maxval as f32).clamp(0.0, 1.0));
                }
            } else {
                for i in 0..sample_count {
                    elevations.push((f32::from(bytes[idx + i]) / maxval as f32).clamp(0.0, 1.0));
                }
            }
        }
        Self::from_grid(w, h, elevations, source_name)
    }

    /// Parse a plain CSV / whitespace elevation matrix (`rows x cols`) in `[0..1]` or metres.
    pub fn from_text_grid(text: &str, source_name: impl Into<String>) -> Result<Self, String> {
        let mut rows: Vec<Vec<f32>> = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let has_comma = trimmed.contains(',');
            let vals: Result<Vec<f32>, String> = if has_comma {
                trimmed
                    .split(',')
                    .map(|tok| {
                        tok.trim()
                            .parse::<f32>()
                            .map_err(|_| format!("Invalid CSV cell '{}'.", tok.trim()))
                    })
                    .collect()
            } else {
                Ok(trimmed
                    .split_whitespace()
                    .filter_map(|tok| tok.parse::<f32>().ok())
                    .collect())
            };
            let vals = vals?;
            if !vals.is_empty() {
                rows.push(vals);
            }
        }
        if rows.len() < 2 {
            return Err("Heightmap text grid needs at least 2 rows.".to_string());
        }
        let width = rows[0].len();
        if width < 2 || rows.iter().any(|r| r.len() != width) {
            return Err("Heightmap text grid rows must have equal width >= 2.".to_string());
        }
        let height = rows.len();
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for row in &rows {
            for &v in row {
                if v.is_finite() {
                    min_v = min_v.min(v);
                    max_v = max_v.max(v);
                }
            }
        }
        let needs_norm = min_v < 0.0 || max_v > 1.0;
        let span = (max_v - min_v).max(1e-5);
        let mut elevations = Vec::with_capacity(width * height);
        for row in rows {
            for v in row {
                let norm = if needs_norm { (v - min_v) / span } else { v };
                elevations.push(norm.clamp(0.0, 1.0));
            }
        }
        Self::from_grid(width, height, elevations, source_name)
    }
}

impl TerrainSource for OsmHeightmapSource {
    fn sample_normalized(&self, nx: f32, nz: f32) -> f32 {
        let fx = nx.clamp(0.0, 1.0) * (self.width - 1) as f32;
        let fz = nz.clamp(0.0, 1.0) * (self.height - 1) as f32;
        let x0 = (fx.floor() as usize).min(self.width - 1);
        let z0 = (fz.floor() as usize).min(self.height - 1);
        let x1 = (x0 + 1).min(self.width - 1);
        let z1 = (z0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let tz = fz - z0 as f32;
        let v00 = self.elevations[z0 * self.width + x0];
        let v10 = self.elevations[z0 * self.width + x1];
        let v01 = self.elevations[z1 * self.width + x0];
        let v11 = self.elevations[z1 * self.width + x1];
        let a = v00 + (v10 - v00) * tx;
        let b = v01 + (v11 - v01) * tx;
        (a + (b - a) * tz).clamp(0.0, 1.0)
    }

    fn source_name(&self) -> &str {
        &self.source_name
    }
}

/// Procedural multi-engine terrain source implementing CSM-style continental
/// tectonics, WorldBox-style island archipelagos, Pangaea, and Highland Basins.
pub struct ProceduralTerrainSource<'a> {
    pub seed: u64,
    pub style: WorldEngineStyle,
    pub sea_level: f32,
    pub osm: Option<&'a OsmHeightmapSource>,
}

impl<'a> TerrainSource for ProceduralTerrainSource<'a> {
    fn sample_normalized(&self, nx: f32, nz: f32) -> f32 {
        if self.style == WorldEngineStyle::OsmImport {
            if let Some(osm) = self.osm {
                let base = osm.sample_normalized(nx, nz);
                let detail = (fbm2(nx * 24.0, nz * 24.0, 3, self.seed ^ 0x55AA) - 0.5) * 0.025;
                return (base + detail).clamp(0.0, 1.0);
            }
        }
        sample_style_elevation_norm(nx, nz, self.seed, self.style, self.sea_level)
    }

    fn source_name(&self) -> &str {
        if self.style == WorldEngineStyle::OsmImport {
            if let Some(osm) = self.osm {
                return &osm.source_name;
            }
            return "OSM Coastal Fallback";
        }
        self.style.label()
    }
}

/// Core multi-octave domain-warped elevation evaluator in `[0.0, 1.0]`.
#[must_use]
pub fn sample_style_elevation_norm(
    nx: f32,
    nz: f32,
    seed: u64,
    style: WorldEngineStyle,
    sea_level: f32,
) -> f32 {
    // 2-stage domain warp for realistic curved coastlines and mountain arcs.
    let qx = fbm2(nx * 2.1 + 1.7, nz * 2.1 + 9.2, 4, seed ^ 0xA11CE) - 0.5;
    let qz = fbm2(nx * 2.1 + 8.3, nz * 2.1 + 2.8, 4, seed ^ 0xB22DF) - 0.5;
    let rx = fbm2(
        nx * 3.2 + 1.4 * qx + 4.1,
        nz * 3.2 + 1.4 * qz + 1.6,
        3,
        seed ^ 0xC33E0,
    ) - 0.5;
    let rz = fbm2(
        nx * 3.2 + 1.4 * qx + 7.9,
        nz * 3.2 + 1.4 * qz + 6.4,
        3,
        seed ^ 0xD44F1,
    ) - 0.5;

    let wx = nx + 0.14 * qx + 0.07 * rx;
    let wz = nz + 0.14 * qz + 0.07 * rz;

    let edge = edge_taper(nx, nz);

    match style {
        WorldEngineStyle::RealisticContinents | WorldEngineStyle::OsmImport => {
            let continent = fbm2(wx * 2.4, wz * 2.4, 6, seed ^ 0x1010);
            let shelf = fbm2(wx * 5.2, wz * 5.2, 4, seed ^ 0x2020) * 0.18;
            let belt_noise = fbm2(wx * 1.9 + 3.1, wz * 1.9 - 2.4, 4, seed ^ 0x3030);
            let belt = (1.0 - ((belt_noise - 0.5).abs() * 4.2).clamp(0.0, 1.0)).powi(2);
            let ridges = ridged_fbm2(wx * 7.5, wz * 7.5, 5, seed ^ 0x4040);
            let plains = fbm2(nx * 14.0, nz * 14.0, 3, seed ^ 0x5050) * 0.08;
            let base = continent * 0.72 + shelf + plains;
            let raw = base + belt * ridges * 0.44;
            let shifted = (raw - 0.08) * (0.28 + 0.72 * edge);
            shifted.clamp(0.0, 1.0)
        }
        WorldEngineStyle::FantasyArchipelago => {
            let islands = fbm2(wx * 4.6, wz * 4.6, 5, seed ^ 0x1122);
            let atoll = fbm2(wx * 9.5, wz * 9.5, 4, seed ^ 0x3344);
            let volcano = ridged_fbm2(wx * 6.0, wz * 6.0, 5, seed ^ 0x5566);
            let mask = (islands * 0.78 + atoll * 0.22) * (0.25 + 0.75 * edge);
            let peak_boost = ((mask - sea_level).max(0.0) * 1.8).clamp(0.0, 1.0);
            let h = mask * 0.76 + volcano * peak_boost * 0.42;
            h.clamp(0.0, 1.0)
        }
        WorldEngineStyle::Pangaea => {
            let dx = (wx - 0.5) * 2.0;
            let dz = (wz - 0.5) * 2.0;
            let dist = (dx * dx + dz * dz).sqrt();
            let radial = (1.0 - dist.powf(1.35)).clamp(0.0, 1.0);
            let detail = fbm2(wx * 3.8, wz * 3.8, 5, seed ^ 0x6677);
            let inland_sea = fbm2(wx * 5.0 + 1.2, wz * 5.0 + 4.4, 3, seed ^ 0x7788);
            let sea_dip = if dist < 0.45 && inland_sea < 0.36 {
                (0.36 - inland_sea) * 0.65
            } else {
                0.0
            };
            let spine = ridged_fbm2(wx * 6.5, wz * 6.5, 5, seed ^ 0x8899);
            let h = radial * 0.56 + detail * 0.34 + spine * radial * 0.30 - sea_dip;
            (h * (0.2 + 0.8 * edge)).clamp(0.0, 1.0)
        }
        WorldEngineStyle::HighlandBasins => {
            let macro_h = fbm2(wx * 2.8, wz * 2.8, 5, seed ^ 0x99AA);
            // Soft terracing for realistic highland plateaus and stepped basins.
            let terraced = (macro_h * 6.0).floor() / 6.0 * 0.35 + macro_h * 0.65;
            let ridges = ridged_fbm2(wx * 8.5, wz * 8.5, 5, seed ^ 0xAABB);
            let canyon_carve = (1.0
                - ((fbm2(wx * 4.2, wz * 4.2, 4, seed ^ 0xCCDD) - 0.5).abs() * 6.0).clamp(0.0, 1.0))
                * 0.22;
            let h = (0.18 + terraced * 0.58 + ridges * 0.32 - canyon_carve) * (0.25 + 0.75 * edge);
            h.clamp(0.0, 1.0)
        }
    }
}

/// Summary telemetry computed alongside a generated terrain field.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainSummary {
    pub land_fraction: f32,
    pub river_cells: usize,
    pub peak_elevation_m: f32,
    pub osm_loaded: bool,
    pub status_message: String,
}

/// Fully generated world height, hydrology, and biome field.
#[derive(Debug, Clone)]
pub struct GeneratedTerrainField {
    pub spec: WorldGenSpec,
    pub composite_seed: CompositeSeed,
    pub grid: usize,
    pub world_extent_m: f32,
    pub height_scale: f32,
    pub water_level_m: f32,
    pub heights: Vec<f32>,
    pub biomes: Vec<u8>,
    pub flow: Vec<f32>,
    pub temperature: Vec<f32>,
    pub moisture: Vec<f32>,
    /// Centered world coordinates `(x, z)` in `[-extent/2, +extent/2]` for initial camera & hub.
    pub spawn_focus_xz: [f32; 2],
    pub summary: TerrainSummary,
}

impl GeneratedTerrainField {
    /// Sample bilinear terrain elevation at centered world coordinates `[-extent/2, +extent/2]`.
    #[must_use]
    pub fn sample_height_centered(&self, wx: f32, wz: f32) -> f32 {
        let half = self.world_extent_m * 0.5;
        self.sample_height_0_to_extent(wx + half, wz + half)
    }

    /// Sample bilinear terrain elevation at `[0, world_extent_m]` coordinates.
    #[must_use]
    pub fn sample_height_0_to_extent(&self, x: f32, z: f32) -> f32 {
        let g = self.grid;
        let cell = self.world_extent_m / (g - 1) as f32;
        let gx = (x / cell).clamp(0.0, (g - 1) as f32);
        let gz = (z / cell).clamp(0.0, (g - 1) as f32);
        let x0 = gx.floor() as usize;
        let z0 = gz.floor() as usize;
        let x1 = (x0 + 1).min(g - 1);
        let z1 = (z0 + 1).min(g - 1);
        let tx = gx - x0 as f32;
        let tz = gz - z0 as f32;
        let a = self.heights[z0 * g + x0]
            + (self.heights[z0 * g + x1] - self.heights[z0 * g + x0]) * tx;
        let b = self.heights[z1 * g + x0]
            + (self.heights[z1 * g + x1] - self.heights[z1 * g + x0]) * tx;
        a + (b - a) * tz
    }

    /// Sample biome id at centered world coordinates `[-extent/2, +extent/2]`.
    #[must_use]
    pub fn biome_at_centered(&self, wx: f32, wz: f32) -> u8 {
        let half = self.world_extent_m * 0.5;
        let u = ((wx + half) / self.world_extent_m).clamp(0.0, 1.0);
        let v = ((wz + half) / self.world_extent_m).clamp(0.0, 1.0);
        let gx = ((u * (self.grid - 1) as f32).round() as usize).min(self.grid - 1);
        let gz = ((v * (self.grid - 1) as f32).round() as usize).min(self.grid - 1);
        self.biomes[gz * self.grid + gx]
    }

    /// Finite-difference surface normal at grid cell `(x, z)`.
    #[must_use]
    pub fn normal_at(&self, x: usize, z: usize) -> [f32; 3] {
        let g = self.grid;
        let cell = self.world_extent_m / (g - 1) as f32;
        let xm = x.saturating_sub(1);
        let xp = (x + 1).min(g - 1);
        let zm = z.saturating_sub(1);
        let zp = (z + 1).min(g - 1);
        let dx = (self.heights[z * g + xp] - self.heights[z * g + xm])
            / ((xp - xm).max(1) as f32 * cell);
        let dz = (self.heights[zp * g + x] - self.heights[zm * g + x])
            / ((zp - zm).max(1) as f32 * cell);
        let len = (dx * dx + 1.0 + dz * dz).sqrt();
        [-dx / len, 1.0 / len, -dz / len]
    }
}

/// Generate a complete terrain field with 4 pipeline stages reported to `on_progress(stage, total, label)`.
pub fn generate_world_field<F>(
    spec: &WorldGenSpec,
    grid: usize,
    osm: Option<&OsmHeightmapSource>,
    mut on_progress: F,
) -> GeneratedTerrainField
where
    F: FnMut(u8, u8, &str),
{
    const MAX_GRID: usize = 4096;
    let grid = grid.clamp(32, MAX_GRID);
    let composite = CompositeSeed::from_spec(spec);
    let seed = composite.effective_seed();
    let world_extent_m = spec.world_size.extent_m();
    let height_scale = 260.0_f32;
    let water_level_m = spec.sea_level.clamp(0.15, 0.65) * height_scale;

    on_progress(1, 4, "1/4 Seeding & Tectonics");
    let source = ProceduralTerrainSource {
        seed,
        style: spec.world_style,
        sea_level: spec.sea_level.clamp(0.15, 0.65),
        osm,
    };

    on_progress(2, 4, "2/4 Domain-Warped Continents");
    let mut heights = vec![0.0_f32; grid * grid];
    for z in 0..grid {
        let nz = z as f32 / (grid - 1) as f32;
        for x in 0..grid {
            let nx = x as f32 / (grid - 1) as f32;
            let h01 = source.sample_normalized(nx, nz);
            heights[z * grid + x] = (h01 * height_scale).clamp(0.0, height_scale);
        }
    }

    on_progress(3, 4, "3/4 Erosion & Rivers");
    let erosion_passes = ((spec.erosion_strength.clamp(0.0, 1.0) * 18.0).round() as usize)
        .min(if grid <= 160 { 5 } else { 18 });
    if erosion_passes > 0 {
        erode_thermal_grid(&mut heights, grid, world_extent_m, erosion_passes);
    }
    let flow = compute_flow_accumulation(&heights, grid);
    let river_threshold = (grid as f32 * 0.42).max(24.0);
    let river_cells = carve_rivers_grid(
        &mut heights,
        &flow,
        water_level_m,
        river_threshold,
        spec.erosion_strength,
    );

    on_progress(4, 4, "4/4 Biomes & Climate");
    let (biomes, temperature, moisture) = classify_climate_and_biomes(
        &heights,
        &flow,
        grid,
        water_level_m,
        height_scale,
        river_threshold,
        spec.climate,
        seed,
    );

    let spawn_focus_xz =
        find_best_spawn_focus(&heights, &biomes, grid, world_extent_m, water_level_m);
    let land_count = heights.iter().filter(|&&h| h >= water_level_m).count();
    let land_fraction = land_count as f32 / heights.len() as f32;
    let peak_elevation_m = heights.iter().copied().fold(0.0_f32, f32::max);
    let osm_loaded = spec.world_style == WorldEngineStyle::OsmImport && osm.is_some();
    let status_message = if spec.world_style == WorldEngineStyle::OsmImport && osm.is_none() {
        "No local OSM/heightmap file selected; using procedural coastal valley fallback."
            .to_string()
    } else if let Some(osm) = osm.filter(|_| spec.world_style == WorldEngineStyle::OsmImport) {
        format!(
            "Imported {} ({}x{})",
            osm.source_name, osm.width, osm.height
        )
    } else {
        format!(
            "{} · {:.0}% land",
            spec.world_style.label(),
            land_fraction * 100.0
        )
    };

    GeneratedTerrainField {
        spec: spec.clone(),
        composite_seed: composite,
        grid,
        world_extent_m,
        height_scale,
        water_level_m,
        heights,
        biomes,
        flow,
        temperature,
        moisture,
        spawn_focus_xz,
        summary: TerrainSummary {
            land_fraction,
            river_cells,
            peak_elevation_m,
            osm_loaded,
            status_message,
        },
    }
}

/// Fast 2D preview helper (typically `144x144`) returning RGBA bytes with Lambertian hillshading.
#[must_use]
pub fn render_preview_rgba(field: &GeneratedTerrainField) -> Vec<u8> {
    let g = field.grid;
    let mut rgba = Vec::with_capacity(g * g * 4);
    let light = [-0.55_f32, 0.72, -0.42];
    let light_len = (light[0] * light[0] + light[1] * light[1] + light[2] * light[2]).sqrt();
    let lx = light[0] / light_len;
    let ly = light[1] / light_len;
    let lz = light[2] / light_len;

    for z in 0..g {
        for x in 0..g {
            let i = z * g + x;
            let h = field.heights[i];
            let biome = field.biomes[i];
            let mut rgb = biome_rgb(biome, (h / field.height_scale).clamp(0.0, 1.0));
            let n = field.normal_at(x, z);
            let lambert = (n[0] * lx + n[1] * ly + n[2] * lz).clamp(0.32, 1.18);
            let shade = if h < field.water_level_m {
                0.92 + 0.08 * (h / field.water_level_m.max(1.0))
            } else {
                lambert
            };
            // Subtle shoreline contour highlight.
            if (h - field.water_level_m).abs() < 1.6 {
                rgb[0] = (rgb[0] * 0.88).clamp(0.0, 1.0);
                rgb[1] = (rgb[1] * 0.90).clamp(0.0, 1.0);
                rgb[2] = (rgb[2] * 0.94).clamp(0.0, 1.0);
            }
            rgba.push((rgb[0] * shade * 255.0).clamp(0.0, 255.0) as u8);
            rgba.push((rgb[1] * shade * 255.0).clamp(0.0, 255.0) as u8);
            rgba.push((rgb[2] * shade * 255.0).clamp(0.0, 255.0) as u8);
            rgba.push(255);
        }
    }
    rgba
}

/// Natural biome color RGB in `[0.0, 1.0]` for both 3D vertex colors and 2D minimaps.
#[must_use]
pub fn biome_rgb(biome: u8, height_norm: f32) -> [f32; 3] {
    let alt_shade = 0.88 + 0.14 * height_norm.clamp(0.0, 1.0);
    let base = match biome {
        BIOME_DEEP_OCEAN => [0.06, 0.17, 0.40],
        BIOME_SHALLOW_OCEAN => [0.15, 0.42, 0.72],
        BIOME_BEACH => [0.85, 0.79, 0.56],
        BIOME_DESERT => [0.82, 0.71, 0.41],
        BIOME_SAVANNA => [0.65, 0.67, 0.32],
        BIOME_GRASSLAND => [0.35, 0.62, 0.28],
        BIOME_FOREST => [0.16, 0.43, 0.20],
        BIOME_TAIGA => [0.18, 0.34, 0.24],
        BIOME_TUNDRA => [0.54, 0.59, 0.53],
        BIOME_ROCK => [0.47, 0.46, 0.47],
        BIOME_SNOW => [0.94, 0.96, 0.99],
        BIOME_RIVER => [0.16, 0.52, 0.84],
        _ => [0.35, 0.62, 0.28],
    };
    [
        (base[0] * alt_shade).min(1.0),
        (base[1] * alt_shade).min(1.0),
        (base[2] * alt_shade).min(1.0),
    ]
}

fn erode_thermal_grid(heights: &mut [f32], grid: usize, extent_m: f32, passes: usize) {
    let cell_m = extent_m / (grid - 1) as f32;
    let talus = (cell_m * 0.22).clamp(0.6, 5.0);
    let mut delta = vec![0.0_f32; heights.len()];
    for _ in 0..passes {
        delta.fill(0.0);
        for z in 1..(grid - 1) {
            for x in 1..(grid - 1) {
                let i = z * grid + x;
                let h = heights[i];
                let nbrs = [
                    (i - 1, heights[i - 1]),
                    (i + 1, heights[i + 1]),
                    (i - grid, heights[i - grid]),
                    (i + grid, heights[i + grid]),
                ];
                let mut lowest_idx = i;
                let mut lowest_h = h;
                for (ni, nh) in nbrs {
                    if nh < lowest_h {
                        lowest_h = nh;
                        lowest_idx = ni;
                    }
                }
                let diff = h - lowest_h;
                if diff > talus {
                    let move_amt = (diff - talus) * 0.28;
                    delta[i] -= move_amt;
                    delta[lowest_idx] += move_amt;
                }
            }
        }
        for (h, d) in heights.iter_mut().zip(delta.iter()) {
            *h = (*h + *d).max(0.0);
        }
    }
}

fn compute_flow_accumulation(heights: &[f32], grid: usize) -> Vec<f32> {
    let mut order: Vec<usize> = (0..heights.len()).collect();
    order.sort_by(|&a, &b| {
        heights[b]
            .partial_cmp(&heights[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut flow = vec![1.0_f32; heights.len()];
    for &i in &order {
        let x = i % grid;
        let z = i / grid;
        if x == 0 || z == 0 || x + 1 >= grid || z + 1 >= grid {
            continue;
        }
        let here = heights[i];
        let mut best_n = None;
        let mut best_slope = 0.0_f32;
        for dz in -1_isize..=1 {
            for dx in -1_isize..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let nx = (x as isize + dx) as usize;
                let nz = (z as isize + dz) as usize;
                let ni = nz * grid + nx;
                let dist = if dx != 0 && dz != 0 {
                    std::f32::consts::SQRT_2
                } else {
                    1.0
                };
                let slope = (here - heights[ni]) / dist;
                if slope > best_slope {
                    best_slope = slope;
                    best_n = Some(ni);
                }
            }
        }
        if let Some(target) = best_n {
            flow[target] += flow[i];
        }
    }
    flow
}

fn carve_rivers_grid(
    heights: &mut [f32],
    flow: &[f32],
    water_level_m: f32,
    river_threshold: f32,
    erosion_strength: f32,
) -> usize {
    let mut count = 0usize;
    let strength = (0.35 + 0.65 * erosion_strength).clamp(0.2, 1.0);
    for (h, &f) in heights.iter_mut().zip(flow.iter()) {
        if *h > water_level_m && f > river_threshold {
            count += 1;
            let depth =
                (((f - river_threshold) / river_threshold).sqrt().min(1.5)) * 3.2 * strength;
            *h = (*h - depth).max(water_level_m - 0.6);
        }
    }
    count
}

// Private worldgen stage: inputs are independent scalar knobs from one call site; a params struct adds no clarity.
#[allow(clippy::too_many_arguments)]
fn classify_climate_and_biomes(
    heights: &[f32],
    flow: &[f32],
    grid: usize,
    water_level_m: f32,
    height_scale: f32,
    river_threshold: f32,
    climate: ClimatePreset,
    seed: u64,
) -> (Vec<u8>, Vec<f32>, Vec<f32>) {
    let shallow_band = 0.055 * height_scale;
    let mut biomes = vec![BIOME_GRASSLAND; heights.len()];
    let mut temps = vec![0.5_f32; heights.len()];
    let mut moistures = vec![0.5_f32; heights.len()];

    let temp_off = climate.temp_offset();
    let moist_off = climate.moisture_offset();
    let contrast = climate.contrast();

    for z in 0..grid {
        let nz = z as f32 / (grid - 1) as f32;
        let lat = (nz - 0.5).abs() * 2.0;
        for x in 0..grid {
            let nx = x as f32 / (grid - 1) as f32;
            let i = z * grid + x;
            let h = heights[i];
            let alt =
                ((h - water_level_m) / (height_scale - water_level_m).max(1.0)).clamp(0.0, 1.0);

            let micro_t = (fbm2(nx * 6.0, nz * 6.0, 3, seed ^ 0x7171) - 0.5) * 0.16;
            let base_temp = (1.0 - lat * 0.85) - alt * 0.80 + micro_t;
            let temp = (0.5 + (base_temp - 0.5) * contrast + temp_off).clamp(0.0, 1.0);

            // Orographic rain shadow: high upwind peaks dry out leeward lowlands.
            let upwind_x = x.saturating_sub((grid / 28).max(2));
            let upwind_h = heights[z * grid + upwind_x];
            let shadow = ((upwind_h - h) / height_scale).max(0.0) * 0.55;
            let wind = fbm2(nx * 4.8 + 2.7, nz * 4.8 - 1.3, 4, seed ^ 0x8282);
            let river_wet = (flow[i] / (river_threshold * 1.5)).min(0.35);
            let base_moist = wind * 0.72 + river_wet + 0.14 - shadow;
            let moist = (0.5 + (base_moist - 0.5) * contrast + moist_off).clamp(0.0, 1.0);

            temps[i] = temp;
            moistures[i] = moist;

            biomes[i] = if h < water_level_m - shallow_band {
                BIOME_DEEP_OCEAN
            } else if h < water_level_m {
                BIOME_SHALLOW_OCEAN
            } else if h < water_level_m + 2.2 {
                BIOME_BEACH
            } else if flow[i] > river_threshold {
                BIOME_RIVER
            } else if alt > 0.78 {
                if temp < 0.45 {
                    BIOME_SNOW
                } else {
                    BIOME_ROCK
                }
            } else if temp < 0.20 {
                BIOME_TUNDRA
            } else if temp < 0.38 {
                if moist > 0.44 {
                    BIOME_TAIGA
                } else {
                    BIOME_TUNDRA
                }
            } else if temp > 0.66 && moist < 0.34 {
                BIOME_DESERT
            } else if temp > 0.56 && moist < 0.46 {
                BIOME_SAVANNA
            } else if moist > 0.56 {
                BIOME_FOREST
            } else {
                BIOME_GRASSLAND
            };
        }
    }
    (biomes, temps, moistures)
}

fn find_best_spawn_focus(
    heights: &[f32],
    biomes: &[u8],
    grid: usize,
    extent_m: f32,
    water_level_m: f32,
) -> [f32; 2] {
    let half = extent_m * 0.5;
    let margin = (grid / 8).max(2);
    let mut best_score = f32::NEG_INFINITY;
    let mut best_xz = [0.0_f32, 0.0_f32];
    let step = (grid / 48).max(1);

    for z in (margin..(grid - margin)).step_by(step) {
        for x in (margin..(grid - margin)).step_by(step) {
            let i = z * grid + x;
            let h = heights[i];
            if h < water_level_m + 3.0 || h > water_level_m + 55.0 {
                continue;
            }
            let b = biomes[i];
            let biome_bonus = match b {
                BIOME_GRASSLAND | BIOME_FOREST => 12.0,
                BIOME_SAVANNA | BIOME_BEACH => 7.0,
                BIOME_RIVER => 10.0,
                _ => 2.0,
            };
            let dx = (heights[i + 1] - heights[i - 1]).abs();
            let dz = (heights[i + grid] - heights[i - grid]).abs();
            let flatness = 15.0 - (dx + dz);
            let center_dist = ((x as f32 / grid as f32 - 0.5).powi(2)
                + (z as f32 / grid as f32 - 0.5).powi(2))
            .sqrt();
            let score = biome_bonus + flatness - center_dist * 14.0;
            if score > best_score {
                best_score = score;
                let wx = (x as f32 / (grid - 1) as f32) * extent_m - half;
                let wz = (z as f32 / (grid - 1) as f32) * extent_m - half;
                best_xz = [wx, wz];
            }
        }
    }
    if best_score == f32::NEG_INFINITY {
        // No lowland cell qualified (all-ocean or all-peak map): fall back to the
        // highest cell so the default spawn is never placed in the sea.
        let idx = heights
            .iter()
            .enumerate()
            .fold(
                (0usize, f32::MIN),
                |acc, (i, &h)| if h > acc.1 { (i, h) } else { acc },
            )
            .0;
        let cell = extent_m / (grid - 1) as f32;
        return [
            (idx % grid) as f32 * cell - half,
            (idx / grid) as f32 * cell - half,
        ];
    }
    best_xz
}

fn edge_taper(nx: f32, nz: f32) -> f32 {
    let m = 0.07;
    let ex = (nx / m).min((1.0 - nx) / m).clamp(0.0, 1.0);
    let ez = (nz / m).min((1.0 - nz) / m).clamp(0.0, 1.0);
    let t = ex.min(ez);
    t * t * (3.0 - 2.0 * t)
}

/// Fast deterministic 2D multi-octave value noise in `[0.0, 1.0]`.
#[inline]
#[must_use]
pub fn fbm2(x: f32, z: f32, octaves: u32, seed: u64) -> f32 {
    let mut sum = 0.0_f32;
    let mut amp = 1.0_f32;
    let mut freq = 1.0_f32;
    let mut norm = 0.0_f32;
    let octaves = octaves.min(16);
    for oct in 0..octaves {
        let oct_seed = seed ^ (u64::from(oct).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let sx = x * freq;
        let sz = z * freq;
        if !sx.is_finite() || !sz.is_finite() {
            break;
        }
        sum += value_noise2(sx, sz, oct_seed) * amp;
        norm += amp;
        freq *= 2.03;
        amp *= 0.5;
    }
    if norm > 0.0 {
        (sum / norm).clamp(0.0, 1.0)
    } else {
        0.5
    }
}

/// Ridged multifractal fBm in `[0.0, 1.0]` for crisp alpine ridges.
#[inline]
#[must_use]
pub fn ridged_fbm2(x: f32, z: f32, octaves: u32, seed: u64) -> f32 {
    let mut sum = 0.0_f32;
    let mut amp = 0.5_f32;
    let mut freq = 1.0_f32;
    let mut norm = 0.0_f32;
    let octaves = octaves.min(16);
    for oct in 0..octaves {
        let oct_seed = seed ^ (u64::from(oct).wrapping_mul(0xBF58_476D_1CE4_E5B9));
        let sx = x * freq;
        let sz = z * freq;
        if !sx.is_finite() || !sz.is_finite() {
            break;
        }
        let n = value_noise2(sx, sz, oct_seed) * 2.0 - 1.0;
        let r = 1.0 - n.abs();
        sum += r * r * amp;
        norm += amp;
        freq *= 2.07;
        amp *= 0.5;
    }
    if norm > 0.0 {
        (sum / norm).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn value_noise2(x: f32, z: f32, seed: u64) -> f32 {
    let xi = x.floor() as i32;
    let zi = z.floor() as i32;
    let fx = x - xi as f32;
    let fz = z - zi as f32;
    let u = fx * fx * (3.0 - 2.0 * fx);
    let v = fz * fz * (3.0 - 2.0 * fz);
    let h00 = hash_grid(xi, zi, seed);
    let h10 = hash_grid(xi + 1, zi, seed);
    let h01 = hash_grid(xi, zi + 1, seed);
    let h11 = hash_grid(xi + 1, zi + 1, seed);
    let a = h00 + (h10 - h00) * u;
    let b = h01 + (h11 - h01) * u;
    a + (b - a) * v
}

#[inline]
fn hash_grid(x: i32, z: i32, seed: u64) -> f32 {
    let mut h = seed ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= (z as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    ((h >> 40) as f32) / 16_777_215.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_seed_is_deterministic_and_sensitive_to_settings() {
        let spec_a = WorldGenSpec::default();
        let spec_b = WorldGenSpec::default();
        let a = CompositeSeed::from_spec(&spec_a);
        let b = CompositeSeed::from_spec(&spec_b);
        assert_eq!(a.formatted(), b.formatted());
        assert_eq!(a.base_code.len(), SEED_BASE_LEN);
        assert_eq!(a.tail_code.len(), SEED_TAIL_LEN);

        let mut diff_climate = spec_a.clone();
        diff_climate.climate = ClimatePreset::AridCanyon;
        let c = CompositeSeed::from_spec(&diff_climate);
        assert_eq!(a.base_code, c.base_code);
        assert_ne!(a.tail_code, c.tail_code);

        let mut diff_style = spec_a.clone();
        diff_style.world_style = WorldEngineStyle::FantasyArchipelago;
        let d = CompositeSeed::from_spec(&diff_style);
        assert_eq!(a.base_code, d.base_code);
        assert_ne!(a.tail_code, d.tail_code);

        let mut diff_civs = spec_a;
        diff_civs.civ_count = 9;
        let e = CompositeSeed::from_spec(&diff_civs);
        assert_eq!(a.base_code, e.base_code);
        assert_ne!(a.tail_code, e.tail_code);
    }

    #[test]
    fn composite_seed_parses_base_only_and_base_tail() {
        let spec = WorldGenSpec::default();
        let expected = CompositeSeed::from_spec(&spec);

        let full = CompositeSeed::parse_with_spec(&expected.formatted(), &spec);
        assert_eq!(full.composite.base_code, expected.base_code);
        assert_eq!(full.tail_matches_settings, Some(true));

        let base_only = CompositeSeed::parse_with_spec(&expected.base_code, &spec);
        assert_eq!(base_only.composite.base_code, expected.base_code);
        assert_eq!(base_only.tail_matches_settings, None);

        let mismatched =
            CompositeSeed::parse_with_spec(&format!("{}-AAAAAA", expected.base_code), &spec);
        assert_eq!(mismatched.composite.base_code, expected.base_code);
        assert_eq!(mismatched.tail_matches_settings, Some(false));
    }

    #[test]
    fn generated_world_field_has_non_trivial_relief_rivers_and_biomes() {
        let spec = WorldGenSpec::default();
        let field = generate_world_field(&spec, 128, None, |_, _, _| {});
        let min_h = field.heights.iter().copied().fold(f32::MAX, f32::min);
        let max_h = field.heights.iter().copied().fold(f32::MIN, f32::max);
        assert!(
            max_h - min_h > 60.0,
            "expected strong relief, got {min_h}..{max_h}"
        );
        assert!(field.summary.land_fraction > 0.15 && field.summary.land_fraction < 0.85);
        assert!(field.summary.river_cells > 0, "expected carved river cells");

        let mut seen = [false; 12];
        for &b in &field.biomes {
            seen[b as usize] = true;
        }
        let distinct = seen.iter().filter(|&&v| v).count();
        assert!(distinct >= 5, "expected >= 5 biomes, got {distinct}");
    }

    #[test]
    fn osm_heightmap_source_parses_pgm_and_samples_bilinearly() {
        let pgm = b"P2\n2 2\n100\n0 100\n50 100\n";
        let osm = OsmHeightmapSource::from_pgm_bytes(pgm, "test.pgm").expect("pgm");
        assert!((osm.sample_normalized(0.0, 0.0) - 0.0).abs() < 1e-4);
        assert!((osm.sample_normalized(1.0, 0.0) - 1.0).abs() < 1e-4);
        assert!((osm.sample_normalized(0.5, 0.5) - 0.625).abs() < 1e-4);
    }

    #[test]
    fn generated_field_is_bit_identical_for_same_spec() {
        let spec = WorldGenSpec::default();
        let a = generate_world_field(&spec, 96, None, |_, _, _| {});
        let b = generate_world_field(&spec, 96, None, |_, _, _| {});
        assert_eq!(a.heights, b.heights);
        assert_eq!(a.biomes, b.biomes);
        assert_eq!(a.composite_seed.formatted(), b.composite_seed.formatted());
    }

    #[test]
    fn every_engine_style_has_relief_and_plausible_land_fraction() {
        for style in WorldEngineStyle::ALL {
            for seed_base in [1u64, 0xABCDEF, 0x0123_4567_89AB] {
                let spec = WorldGenSpec {
                    world_style: style,
                    seed_base,
                    ..WorldGenSpec::default()
                };
                let f = generate_world_field(&spec, 96, None, |_, _, _| {});
                let min_h = f.heights.iter().copied().fold(f32::MAX, f32::min);
                let max_h = f.heights.iter().copied().fold(f32::MIN, f32::max);
                let land = f.summary.land_fraction;
                assert!(
                    max_h - min_h > 25.0,
                    "{style:?} seed {seed_base}: flat {min_h}..{max_h}"
                );
                assert!(
                    (0.08..=0.92).contains(&land),
                    "{style:?} seed {seed_base}: land {land}"
                );
            }
        }
    }

    #[test]
    fn spawn_focus_is_on_land_for_every_style() {
        for style in WorldEngineStyle::ALL {
            let spec = WorldGenSpec {
                world_style: style,
                ..WorldGenSpec::default()
            };
            let f = generate_world_field(&spec, 96, None, |_, _, _| {});
            let [sx, sz] = f.spawn_focus_xz;
            let h = f.sample_height_centered(sx, sz);
            assert!(
                h >= f.water_level_m,
                "{style:?}: spawn {h} below water {}",
                f.water_level_m
            );
        }
    }

    #[test]
    fn climate_presets_produce_distinct_biome_mixes() {
        let hist = |climate: ClimatePreset| {
            let spec = WorldGenSpec {
                climate,
                ..WorldGenSpec::default()
            };
            let f = generate_world_field(&spec, 96, None, |_, _, _| {});
            let mut counts = [0usize; 12];
            for &b in &f.biomes {
                counts[b as usize] += 1;
            }
            counts
        };
        let arid = hist(ClimatePreset::AridCanyon);
        let frozen = hist(ClimatePreset::FrozenTundra);
        assert_ne!(arid, frozen);
        let dry = |c: &[usize; 12]| c[BIOME_DESERT as usize] + c[BIOME_SAVANNA as usize];
        let cold = |c: &[usize; 12]| {
            c[BIOME_TUNDRA as usize] + c[BIOME_TAIGA as usize] + c[BIOME_SNOW as usize]
        };
        assert!(
            dry(&arid) > dry(&frozen),
            "arid {} vs frozen {}",
            dry(&arid),
            dry(&frozen)
        );
        assert!(
            cold(&frozen) > cold(&arid),
            "frozen {} vs arid {}",
            cold(&frozen),
            cold(&arid)
        );
    }

    #[test]
    fn progress_reports_each_stage_in_order() {
        let mut seen = Vec::new();
        generate_world_field(&WorldGenSpec::default(), 48, None, |s, total, _| {
            assert_eq!(total, 4);
            seen.push(s);
        });
        assert_eq!(seen, vec![1, 2, 3, 4]);
    }

    #[test]
    fn seed_parsing_trims_and_accepts_lowercase_tail() {
        let spec = WorldGenSpec::default();
        let c = CompositeSeed::from_spec(&spec);
        let input = format!(
            "  {}-{}  ",
            c.base_code.to_ascii_lowercase(),
            c.tail_code.to_ascii_lowercase()
        );
        let parsed = CompositeSeed::parse_with_spec(&input, &spec);
        assert_eq!(parsed.composite.base_code, c.base_code);
        assert_eq!(parsed.tail_matches_settings, Some(true));
    }

    #[test]
    fn text_grid_normalizes_metres_and_rejects_ragged_rows() {
        let osm = OsmHeightmapSource::from_text_grid("0,100\n50,200\n", "m.csv").expect("grid");
        assert!(osm.sample_normalized(0.0, 0.0).abs() < 1e-4);
        assert!((osm.sample_normalized(1.0, 1.0) - 1.0).abs() < 1e-4);
        assert!(OsmHeightmapSource::from_text_grid("0,1,2\n0,1\n", "bad").is_err());
    }

    #[test]
    fn pgm_binary_16bit_decodes_and_detects_truncation() {
        let mut bytes = b"P5\n2 2\n65535\n".to_vec();
        for v in [0u16, 65535, 32767, 65535] {
            bytes.extend_from_slice(&v.to_be_bytes());
        }
        let osm = OsmHeightmapSource::from_pgm_bytes(&bytes, "t.pgm").expect("pgm");
        assert!(osm.elevations[0].abs() < 1e-4);
        assert!((osm.elevations[1] - 1.0).abs() < 1e-4);
        assert!(OsmHeightmapSource::from_pgm_bytes(&bytes[..bytes.len() - 1], "t").is_err());
    }

    #[test]
    fn pgm_ascii_comments_with_spaces_and_crlf_are_ignored() {
        // Regression: comment termination must not stop at the first space inside
        // a comment, otherwise the following PGM tokens are parsed as comment text.
        let bytes = b"P2\r\n# generated by tool with spaces\r\n2 2\r\n255\r\n# another spaced comment\r\n0 255\r\n128 64\r\n";
        let osm = OsmHeightmapSource::from_pgm_bytes(bytes, "commented.pgm").expect("pgm");
        assert_eq!(osm.width, 2);
        assert_eq!(osm.height, 2);
        assert!(osm.elevations[0].abs() < 1e-4);
        assert!((osm.elevations[1] - 1.0).abs() < 1e-4);
        assert!((osm.elevations[2] - 128.0 / 255.0).abs() < 1e-4);
        assert!((osm.elevations[3] - 64.0 / 255.0).abs() < 1e-4);
    }

    #[test]
    fn osm_import_uses_source_name_and_reports_loaded() {
        let osm = OsmHeightmapSource::from_grid(2, 2, vec![0.2; 4], "real.pgm").expect("grid");
        let src = ProceduralTerrainSource {
            seed: 1,
            style: WorldEngineStyle::OsmImport,
            sea_level: 0.36,
            osm: Some(&osm),
        };
        assert_eq!(src.source_name(), "real.pgm");
        let spec = WorldGenSpec {
            world_style: WorldEngineStyle::OsmImport,
            ..WorldGenSpec::default()
        };
        let f = generate_world_field(&spec, 64, Some(&osm), |_, _, _| {});
        assert!(f.summary.osm_loaded);
        assert!(f.summary.status_message.contains("real.pgm"));
    }
}

