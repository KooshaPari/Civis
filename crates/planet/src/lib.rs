//! civ-planet - deterministic single-planet geology, weather, day/night, and tides
//!
//! The API is intentionally small and pure so replay/state sync can derive the
//! same climate inputs from tick alone.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod geology;
pub use geology::{BiomeKind, GeologyMap, RegionBiome};
pub mod weather;
pub use weather::{compute_weather, SeasonKind, WeatherCell, WeatherKind};
pub mod seasonal;
pub use seasonal::{apply_modifier, seasonal_modifiers, SeasonalModifiers};

use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// Marker version of this crate's public schema.
pub const SCHEMA_VERSION: &str = "0.1.0-stub";

/// Immutable planet parameters used to derive climate phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanetConfig {
    /// Planet radius in kilometers.
    pub radius_km: u32,
    /// Axial tilt in degrees.
    pub axial_tilt_deg: u16,
    /// Length of one day in ticks.
    pub day_length_ticks: u32,
    /// Length of one year in ticks.
    pub year_length_ticks: u32,
}

/// Immutable moon parameters used to derive tide modulation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MoonConfig {
    /// Length of one lunar orbit in ticks.
    pub orbit_period_ticks: u32,
    /// Maximum tidal offset applied by the moon.
    pub tidal_amplitude: f32,
}

/// Deterministic climate snapshot for a single tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Climate {
    /// Simulation tick this climate was derived from.
    pub tick: u64,
    /// Fractional phase through the current day in `[0, 1)`.
    pub day_phase: f32,
    /// Fractional phase through the current year in `[0, 1)`.
    pub year_phase: f32,
    /// Fractional phase through the current lunar orbit in `[0, 1)`.
    pub moon_phase: f32,
    /// Tide offset induced by the moon.
    pub tide_offset: f32,
}

fn phase(tick: u64, period_ticks: u32) -> f32 {
    let period = period_ticks.max(1) as f32;
    (tick % period_ticks.max(1) as u64) as f32 / period
}

// FR-CIV-ENGINE-INT-001
/// Compute the deterministic climate snapshot for a given tick.
pub fn compute_climate(tick: u64, planet: &PlanetConfig, moon: &MoonConfig) -> Climate {
    let day_phase = phase(tick, planet.day_length_ticks);
    let year_phase = phase(tick, planet.year_length_ticks);
    let moon_phase = phase(tick, moon.orbit_period_ticks);
    let tide_offset = moon.tidal_amplitude * (TAU * moon_phase).sin();

    Climate {
        tick,
        day_phase,
        year_phase,
        moon_phase,
        tide_offset,
    }
}

// FR-CIV-ENGINE-INT-005
/// Determine whether the supplied climate falls within the daytime window.
pub fn is_daytime(climate: &Climate) -> bool {
    (0.25..=0.75).contains(&climate.day_phase)
}

/// A lightweight analytical CSG scar record.
///
/// Off-screen/orbital/planetary events can record impacts as O(1) analytical
/// scars without hydrating voxel chunks. Renderers/meshing can subtract these
/// procedurally when a chunk is eventually materialized.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnalyticalScar {
    /// World-space center of the scar (meters in planet-local coordinates).
    pub center: [f32; 3],
    /// Radius of influence (meters).
    pub radius: f32,
    /// Max depth at center (meters/material units, renderer-defined).
    pub depth: f32,
    /// Material associated with the scar (e.g. exposed substrate/ejecta).
    pub material_id: u16,
    /// Planet epoch when the scar was recorded.
    pub planet_epoch: u64,
}

/// O(1) analytical scar log for off-screen planetary events.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlanetScarLog {
    /// Monotonic planet mutation epoch.
    pub planet_epoch: u64,
    /// Analytical scars in application order.
    pub scars: Vec<AnalyticalScar>,
}

impl PlanetScarLog {
    /// Create an empty scar log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current planet epoch.
    #[must_use]
    pub fn planet_epoch(&self) -> u64 {
        self.planet_epoch
    }

    /// Record an analytical scar without hydrating any 3D chunks.
    ///
    /// This is O(1) with respect to terrain/chunk storage (single Vec push +
    /// epoch increment).
    pub fn record_scar(
        &mut self,
        center: [f32; 3],
        radius: f32,
        depth: f32,
        material_id: u16,
    ) -> u64 {
        let radius = if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            0.0
        };
        let depth = if depth.is_finite() && depth > 0.0 {
            depth
        } else {
            0.0
        };
        // Validate world-space center components consistently with radius/depth:
        // non-finite coordinates are meaningless to the renderer and must not
        // enter the O(1) analytical log. There is no explicit world bound in
        // this crate, so finite and within a defensive magnitude bound.
        const MAX_CENTER_ABS: f32 = 1.0e9;
        let center = center.map(|c| {
            if c.is_finite() && c.abs() <= MAX_CENTER_ABS {
                c
            } else {
                0.0
            }
        });
        self.planet_epoch = self.planet_epoch.saturating_add(1);
        self.scars.push(AnalyticalScar {
            center,
            radius,
            depth,
            material_id,
            planet_epoch: self.planet_epoch,
        });
        self.planet_epoch
    }

    /// Return scars recorded after `cached_epoch`.
    #[must_use]
    pub fn scars_since(&self, cached_epoch: u64) -> &[AnalyticalScar] {
        let idx = self
            .scars
            .partition_point(|scar| scar.planet_epoch <= cached_epoch);
        &self.scars[idx..]
    }

    /// True when the cached planet epoch is stale.
    #[must_use]
    pub fn is_stale(&self, cached_epoch: u64) -> bool {
        self.planet_epoch != cached_epoch
    }
}

/// Earth-like defaults used by the 3D extension foundation.
pub fn defaults_earthlike() -> (PlanetConfig, MoonConfig) {
    (
        PlanetConfig {
            radius_km: 6_371,
            axial_tilt_deg: 23,
            day_length_ticks: 24_000,
            year_length_ticks: 8_766_000,
        },
        MoonConfig {
            orbit_period_ticks: 240_000,
            tidal_amplitude: 0.6,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Covers FR-CIV-PLANET-000 — exposes a semver-like schema version stub.
    #[test]
    fn schema_version_stub() {
        assert!(!SCHEMA_VERSION.is_empty());
        let core = SCHEMA_VERSION
            .split('-')
            .next()
            .expect("SCHEMA_VERSION should contain a semver-like prefix before '-' ");
        let segments: Vec<&str> = core.split('.').collect();
        assert_eq!(segments.len(), 3);
        assert!(segments.iter().all(|part| !part.is_empty()));
    }

    /// Covers FR-CIV-PLANET-001 - day phase wraps deterministically across the day length.
    #[test]
    fn day_phase_wraps_deterministically() {
        let planet = PlanetConfig {
            radius_km: 1,
            axial_tilt_deg: 0,
            day_length_ticks: 10,
            year_length_ticks: 100,
        };
        let moon = MoonConfig {
            orbit_period_ticks: 20,
            tidal_amplitude: 1.0,
        };

        let a = compute_climate(3, &planet, &moon);
        let b = compute_climate(13, &planet, &moon);

        assert_eq!(a.day_phase, 0.3);
        assert_eq!(b.day_phase, 0.3);
    }

    /// Covers FR-CIV-PLANET-002 - moon tide offset remains within the configured amplitude.
    #[test]
    fn tide_offset_stays_within_amplitude() {
        let planet = PlanetConfig {
            radius_km: 1,
            axial_tilt_deg: 0,
            day_length_ticks: 10,
            year_length_ticks: 100,
        };
        let moon = MoonConfig {
            orbit_period_ticks: 12,
            tidal_amplitude: 0.75,
        };

        for tick in 0..48_u64 {
            let climate = compute_climate(tick, &planet, &moon);
            assert!(climate.tide_offset <= moon.tidal_amplitude);
            assert!(climate.tide_offset >= -moon.tidal_amplitude);
        }
    }

    /// Covers FR-CIV-PLANET-003 - daytime is true at noon and false at midnight.
    #[test]
    fn daytime_matches_expected_window() {
        let climate_noon = Climate {
            tick: 0,
            day_phase: 0.5,
            year_phase: 0.0,
            moon_phase: 0.0,
            tide_offset: 0.0,
        };
        let climate_midnight = Climate {
            tick: 0,
            day_phase: 0.0,
            year_phase: 0.0,
            moon_phase: 0.0,
            tide_offset: 0.0,
        };

        assert!(is_daytime(&climate_noon));
        assert!(!is_daytime(&climate_midnight));
    }

    /// Covers FR-CIV-PLANET-004 - earthlike defaults are non-zero and plausible.
    #[test]
    fn defaults_are_sane() {
        let (planet, moon) = defaults_earthlike();

        assert!(planet.radius_km > 0);
        assert!(planet.axial_tilt_deg > 0);
        assert!(planet.day_length_ticks > 0);
        assert!(planet.year_length_ticks > 0);
        assert!(moon.orbit_period_ticks > 0);
        assert!(moon.tidal_amplitude > 0.0);
    }

    /// Covers FR-CIV-PLANET-005 - climate computation is pure and bit-identical across calls.
    #[test]
    fn climate_is_bit_identical_across_calls() {
        let (planet, moon) = defaults_earthlike();
        let a = compute_climate(123_456, &planet, &moon);
        let b = compute_climate(123_456, &planet, &moon);

        assert_eq!(a.tick, b.tick);
        assert_eq!(a.day_phase.to_bits(), b.day_phase.to_bits());
        assert_eq!(a.year_phase.to_bits(), b.year_phase.to_bits());
        assert_eq!(a.moon_phase.to_bits(), b.moon_phase.to_bits());
        assert_eq!(a.tide_offset.to_bits(), b.tide_offset.to_bits());
    }

    /// Covers the climate energy-path invariant that all derived phase fields
    /// remain normalized and the tide offset stays within the configured amplitude.
    #[test]
    fn climate_phases_remain_normalized() {
        let planet = PlanetConfig {
            radius_km: 1,
            axial_tilt_deg: 0,
            day_length_ticks: 7,
            year_length_ticks: 11,
        };
        let moon = MoonConfig {
            orbit_period_ticks: 13,
            tidal_amplitude: 0.75,
        };

        for tick in [0_u64, 1, 6, 7, 10, 11, 12, 13, 42, 99] {
            let climate = compute_climate(tick, &planet, &moon);

            assert_eq!(climate.tick, tick);
            assert!(climate.day_phase >= 0.0 && climate.day_phase < 1.0);
            assert!(climate.year_phase >= 0.0 && climate.year_phase < 1.0);
            assert!(climate.moon_phase >= 0.0 && climate.moon_phase < 1.0);
            assert!(climate.tide_offset <= moon.tidal_amplitude);
            assert!(climate.tide_offset >= -moon.tidal_amplitude);
        }
    }

    /// Analytical scars are O(1) log records and bump the planet epoch.
    #[test]
    fn analytical_scar_log_records_epoch_and_scars() {
        let mut scars = PlanetScarLog::new();
        assert_eq!(scars.planet_epoch(), 0);
        assert!(!scars.is_stale(0));
        assert!(scars.scars_since(0).is_empty());

        let e1 = scars.record_scar([10.0, 20.0, 30.0], 50.0, 3.0, 7);
        let e2 = scars.record_scar([-1.0, 2.0, -3.0], 12.5, 0.5, 9);

        assert_eq!(e1, 1);
        assert_eq!(e2, 2);
        assert_eq!(scars.planet_epoch(), 2);
        assert!(scars.is_stale(1));
        assert!(!scars.is_stale(2));
        assert_eq!(scars.scars.len(), 2);
        assert_eq!(scars.scars[0].planet_epoch, 1);
        assert_eq!(scars.scars[1].material_id, 9);
        assert_eq!(scars.scars_since(0).len(), 2);
        assert_eq!(scars.scars_since(1).len(), 1);
        assert_eq!(scars.scars_since(2).len(), 0);
    }

    /// Invalid scar dimensions are clamped without panicking or hydrating chunks.
    #[test]
    fn analytical_scar_log_clamps_invalid_dimensions() {
        let mut scars = PlanetScarLog::new();
        scars.record_scar([0.0, 0.0, 0.0], f32::NAN, -1.0, 1);
        let scar = scars.scars[0];
        assert_eq!(scar.radius, 0.0);
        assert_eq!(scar.depth, 0.0);
        assert_eq!(scar.planet_epoch, 1);
    }

    /// Non-finite/out-of-bound scar centers are clamped consistently with dimensions.
    #[test]
    fn analytical_scar_log_clamps_invalid_center() {
        let mut scars = PlanetScarLog::new();
        scars.record_scar(
            [f32::NAN, f32::INFINITY, 1.0e30],
            50.0,
            3.0,
            1,
        );
        let scar = scars.scars[0];
        assert_eq!(scar.center, [0.0, 0.0, 0.0]);
        assert_eq!(scar.radius, 50.0);
        assert_eq!(scar.depth, 3.0);
        assert_eq!(scar.planet_epoch, 1);
    }
}
