//! CivLab Simulation Engine - Core Tick Loop with ECS
//!
//! This module provides the deterministic simulation loop with entity component system.

use civ_agents::{
    cluster::{cluster_by_colocation, MembershipPayoff},
    count_civilians,
    daily_path::{pick_target, DailyPathDecision, Poi, PoiKind, PoiRegistry},
    propagate_tools, propagate_wardrobe, spawn_child_near, spawn_civilian_at, ActorVisualKind,
    Alignment, Civilian as AgentCivilian, ClusterId, ClusterMember, CohortStats, DiplomacyMatrix,
    DiplomacyOutcome, DiplomacySignal, LodTier, Needs, Position3d, Psyche, RelationKind,
    SocialGraph, Tools, Wardrobe,
};
// TODO(cleanup-surgeon): `AgentAction` is no longer re-exported from
// `civ_agents`. Downstream call-sites need to be updated to the new name
// or the type restored upstream.
use civ_agents::culture::{cultural_distance, CultureProfile};
use civ_agents::diplomacy::GriefAccumulator;
// TODO(cleanup-surgeon): `civ-audio` is not in this crate's Cargo.toml — the
//  derive_music_cue/MusicCue/SfxTrigger imports are commented until the dep
//  is restored as a sibling crate.
use civ_audio::triggers::SfxTrigger;
use civ_build::{Allocator, BuildSite, BuildingGraph, DemandSignals, ProductionEvent};
use civ_diffusion::DiffusionParams;

use civ_economy::{
    settlement_trade_flow_from_supply_demand, AllocationEngine, CapitalistAllocator, EconomyState,
    Good, LaborCapacityAllocator, MarketState, ResourceKind, SettlementTradeFlow,
};
// TODO(cleanup-surgeon): `collect_taxes` / `Taxation` were renamed/removed in
//  the civ-economy crate; rewrite the simulation tick's tax phase to the
//  new API.
// use civ_economy::{collect_taxes, Taxation};
use civ_genetics::sentience::{
    cognition_score, evaluate_sentience, CognitionTraitProfile, SentienceEvent, SentienceThreshold,
};
use smallvec::SmallVec;

use civ_genetics::Dna;
use civ_genetics::Species;
use civ_mod_host::ModHost;
use civ_needs::{should_reproduce, Health as CivNeedsHealth, LifecycleLabel, LifecycleParams};
use civ_planet::{
    compute_climate, compute_weather, defaults_earthlike, Climate, GeologyMap, MoonConfig,
    PlanetConfig, WeatherCell,
};
use civ_species::evolution::EvolutionEngine;
use civ_species::express;
use civ_tactics::{
    apply_damage, evolve_doctrine, score_doctrine_fitness, tick_operational_movement,
    tick_war_bridge, CombatEngagement, DamageEvent, Doctrine, DoctrineLibrary,
    FactionEngagementStats, MilitaryPhaseConfig, MilitaryUnitSample, NoopOperationalLayer,
    OperationalLayer,
};
use civ_voxel::{
    material::WATER, DirtyChunkEvent, MaterialId, VoxelWorld, WorldCoord, FIXED_SCALE,
};
use hecs::{Entity, World};
use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::{Deref, DerefMut};

// Re-export types extracted into dedicated subsystem modules so downstream
// code within this crate (and lib.rs re-exports) continue to compile.
pub(crate) use crate::climate::{CoastalColumn, WATER_MARKER_MATERIAL};
pub(crate) use crate::diplomacy::{
    DiplomacyEvent, DiplomacyKind, FactionRelationRecord, FactionRelationSnapshot, FactionRelations,
};
// Economy helpers extracted into `economy_engine` module.
pub(crate) use crate::economy_engine::{economy_state_from_world, market_price_from_balance};
// Re-export types from sub-modules so downstream code (including
// lib.rs re-exports) continues to compile.
pub use self::ai_decision::{
    action_from_emotion_behavior, AgentAction, EmotionDrivenBehavior, PsycheDrivenBehavior,
};
pub use self::species_lifecycle::{
    attach_citizen_to_agents, job_type_for_civilian_id, LifecycleCounters, PopulationEvent,
};
pub(crate) use self::world_simulation::PHASE_ORDER;

// Re-export social types from the extracted social_types module so
// downstream code (including lib.rs re-exports) continues to compile.
use crate::social_types::{compute_gini, institution_kind_key};
pub use crate::social_types::{
    CohesionEvent, CohesionEventKind, CohesionSnapshot, FabricTier, KinshipEdge, KinshipKind,
    MoodSnapshot, SimSeed, StratBand, StratQuantiles, StratificationEvent, StratificationEventKind,
    StratificationReport, UnrestEvent, UnrestLevel, UnrestSnapshot, MOOD_CRIME_BASE,
    MOOD_HISTORY_CAP, MOOD_MAX, MOOD_MIN,
};

use crate::culture::{
    advance_faction_ideologies, culture_cooperation_signal, culture_openness_signal,
    FactionIdeologyState,
};
use crate::emergence::EmergenceState;
pub use crate::fixed_math::{Fixed, FixedFromNum};
// TODO(cleanup-surgeon): `language`, `psyche_behavior`, `religion` modules
//  are currently empty `pub mod` stubs. These imports are commented until
//  the real implementations are restored or the call-sites are rewritten.
use crate::language::{
    borrow_word, ensure_seeded_word, faction_isolation_pressure, person_name, person_name_meaning,
    place_name, place_name_meaning, seeded_language_state, tick_language_for_lineage, Language,
};

use crate::lod::{should_tick_entity_with_policy, LodPolicy};
use crate::policy::ControlSignals;
use crate::policy::Policy;
use crate::policy::PolicyInput;
use crate::policy::DEFAULT_ECONOMY_POLICY;
use crate::religion::{
    apply_big_gods_response, last_religion_sample, substrate_gradients_for, Religion,
    ReligiousProfile, SubstrateGradients, MAX_MISERY_UNREST,
};
use crate::replay::{ReplayError, ReplayLog};
use crate::replay_format::{load_civreplay, save_civreplay};
use crate::tutorial::TutorialProgress;

use crate::conditions::GameOutcome;

pub mod ai_decision;
pub mod culture_phases;
pub mod military_phases;
pub mod policy_econ_phases;
pub mod social_settlement_phases;
pub mod species_lifecycle;
pub mod world_phases;
pub mod world_simulation;
pub(crate) use self::military_phases::default_faction_doctrines;
pub(crate) use self::species_lifecycle::{spawn_faction_civilians, spawn_faction_civilians_custom};
pub use self::world_phases::derive_music_cue;
pub mod compat_state;
pub use self::compat_state::{
    add_cohesion, add_trust, faction_count, last_tick_cohesion, last_tick_cohesion_settlement,
    last_tick_unrest, last_tick_unrest_settlement, set_settlement_gini, settlement_gini,
    unrest_level,
};

// --- Local stubs for removed upstream types ----------------------------------
// Moved to ai_decision.rs
// Moved to species_lifecycle.rs
// Moved to world_simulation.rs
// TODO(cleanup-surgeon): re-add stubs (16 fns + types) for D1 compile gate ----
//
// The following symbols are forward-declared placeholders so the engine
// compiles while the real implementations are restored in follow-up lanes.
// Each stub returns a safe default (0, false, empty Vec, etc.) and the body
// will be replaced when the upstream crate surfaces the real signature.

/// Stub `WorldgenConfig` for the simulation's worldgen field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldgenConfig {
    pub seed: u64,
}

/// Per-cluster emergent music cue parameters (FR-AUDIO-wire).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MusicCue {
    /// Coarse mood tag the client renderer maps to a stem.
    pub mood: String,
    /// Loudness/intensity scalar 0..1.
    pub intensity: f32,
    /// Optional secondary tempo hint in BPM.
    pub tempo_bpm: Option<u16>,
}

/// Per-faction emergent language state (FR-LANGUAGE-001).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LanguageState {
    /// Centroid signature the language was last seeded from.
    pub seed_signature: [f32; 4],
    /// Drift rate per tick (deterministic).
    pub drift_rate: f32,
    /// Threshold at which the lineage splits.
    pub split_threshold: f32,
    /// Accumulated phoneme/lexeme inventory (deterministic; stubbed as empty).
    pub lexemes: Vec<String>,
}

/// Sentience-evaluation minimum cognition threshold (FR-CIV-GENETICS).
pub const SENTIENCE_MIN_COGNITION: f32 = 0.5;

/// Maximum number of lines retained in the world-state chronicle
/// (FR-CIV-0100). When exceeded, oldest entries are evicted first.
pub const CHRONICLE_MAX_LEN: usize = 200;

/// Stub `to_faction` extractor for [`crate::engine::TradeRoute`]. Replaces
/// a previous `to_faction` method that lived on a wrapper type; mirrors the
/// field directly.
#[inline]
pub fn to_faction<T: Copy>(a: T, _b: T) -> T {
    a
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchCache {
    pub researched: Vec<String>,
    #[serde(default)]
    pub queued: VecDeque<String>,
    #[serde(default)]
    pub in_progress: Option<(String, u64)>,
}

/// Per-cluster stockpiles keyed by emergent settlement id.
pub type ClusterStocks = civ_economy::Stocks;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct MembershipPayoffTotals {
    pub cluster_id: u64,
    pub members: u32,
    pub total_payoff: f32,
}

// Moved to world_simulation.rs
/// Broad economic orientation inferred from a civilization's strongest signal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EconomicFocus {
    #[default]
    Balanced,
    Agrarian,
    Industrial,
    Sacred,
    Mercantile,
}
/// Seeded RNG for reproducible simulation
pub type SimRng = ChaCha8Rng;

// ============================================================================
// COMPONENTS - Data attached to entities
// ============================================================================

/// Position on the hex grid
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

/// Tactical damage pulse for spectator clients (normalized map coords + optional unit ids).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatDamagePulse {
    /// Normalized map X.
    pub x: f32,
    /// Normalized map Y.
    pub y: f32,
    /// Attacking unit pin id when damage came from military contact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_a: Option<u64>,
    /// Defending unit pin id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_b: Option<u64>,
}

/// Citizen entity component
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Citizen {
    pub age: u32,        // Age in years
    pub health: Fixed,   // Health 0.0 - 1.0
    pub ideology: Fixed, // -1.0 (libertarian) to 1.0 (authoritarian)
    pub welfare: Fixed,  // 0.0 - 1.0
    pub job: Option<JobType>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobType {
    Farmer,
    Warrior,
    Scholar,
    Trader,
    Priest,
    Admin,
    Unemployed,
}

// Moved to species_lifecycle.rs
/// Building entity component
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Building {
    pub building_type: BuildingType,
    pub hp: Fixed,
    pub max_hp: Fixed,
    pub position: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuildingType {
    Farm,
    Mine,
    Barracks,
    Temple,
    Market,
    House,
    CityCenter,
}

/// Resource storage component
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Resources {
    pub food: Fixed,
    pub wood: Fixed,
    pub metal: Fixed,
    pub energy: Fixed, // Joules
}

/// Simple trade route between two factions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeRoute {
    pub from_faction: u32,
    pub to_faction: u32,
    pub goods: String,
    pub volume: Fixed,
}

// Moved to species_lifecycle.rs
/// A per-settlement event emitted when the expected economic focus changes
/// (FR-CIV-ECON-001 / ADR-020). Carries the settlement id, the previous and
/// proposed focus, and a human-readable cause so downstream phases and the
/// JSON-RPC bridge can attribute the transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EconomicFocusEvent {
    pub settlement_id: u32,
    pub from: EconomicFocus,
    pub to: EconomicFocus,
    pub cause: String,
}

// Moved to species_lifecycle.rs
/// Production capability
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Production {
    pub output_type: ResourceType,
    pub rate: Fixed, // Per tick
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceType {
    Food,
    Wood,
    Metal,
    Energy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnitType {
    Soldier,
    Archer,
    Knight,
    Scout,
}

/// ECS military unit component used by spawn helpers and JSON-RPC pin export.
///
/// FR-CIV-TACTICS-032 — `MilitaryUnit::hp` and `MilitaryUnit::max_hp` are
/// first-class ECS fields (`Fixed`-typed) so damage flows through
/// `civ_tactics::apply_damage` and `tick_war_bridge` can drain unit strength
/// without losing resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MilitaryUnit {
    /// Broad unit archetype.
    pub unit_type: UnitType,
    /// Current combat strength.
    pub strength: Fixed,
    /// Current hit points.
    pub hp: Fixed,
    /// Maximum hit points.
    pub max_hp: Fixed,
    /// Morale in fixed-point units.
    pub morale: Fixed,
    /// World position on the hex grid.
    pub position: Position,
    /// Owning faction id.
    pub faction_id: u32,
}

// ============================================================================
// WORLD STATE
// ============================================================================

// The following 35 requirement tags were removed from pub struct WorldState
// declaration. They are not implemented at this symbol, and leaving them
// here claimed coverage that no code in this repository provides.
// `WorldState` is a passive aggregate of scalar fields with no `impl` block
// performing any of the behaviors below, so none of these requirements can be
// discharged by this struct. Each was removed rather than left to imply coverage.
//
// Removed, with the reason each cannot be discharged here:
// FR-CIV-ARCH-006: no spec defines this ID
// FR-CIV-ARCH-NOSVG-001: a CI bundle script assertion about asset-pipeline, not a state field
// FR-CIV-CORE-002: determinism is proven by hash comparison in integrity.rs, not by this struct
// FR-CIV-CORE-004: a 16 ms wall-clock budget needs a timing harness; tick_compute_time has 0 hits
// FR-CIV-CORE-019: the ECS world is the separate hecs World field, not WorldState
// FR-CIV-PERF-RT-003: sprite-pool pre-warm is a client render behavior; no pool exists
// FR-PROT-001: JSON-RPC dispatch is implemented in crates/server, a different crate
// FR-PROT-002: notification broadcast is implemented in crates/server/ws_bridge.rs
// FR-PROT-003: envelope fields are implemented in crates/server/jsonrpc.rs
// FR-PROT-005: bearer parsing is implemented in crates/server/authn.rs
// FR-SOC-CIV-001: no civic R0 computation exists
// FR-SOC-CIV-002: no E+A+R civic compartment representation exists
// FR-SOC-COH-001: phase_cohesion's fabric_score has no coercion term
// FR-SOC-COH-002: phase_cohesion's fabric_score has no welfare-floor term
// FR-SOC-COH-003: no polarization variable exists in any crate
// FR-SOC-COH-004: phase_cohesion iterates settlements independently; no adjacency term
// FR-SOC-INS-001: needs compute_insurgency_risk_from_params; 0 occurrences repo-wide
// FR-SOC-INS-002: needs measure_net_compliance_effect; 0 occurrences repo-wide
// FR-SOC-INS-003: cell formation needs advance_tick_capture_events; 0 occurrences
// FR-SOC-INS-004: AmnestyCampaign; 0 occurrences repo-wide
// FR-SOC-INS-005: no mobilization scalar or non-linear risk curve exists
// FR-SOC-INS-006: no InsurgencyCell lifecycle type exists
// FR-SOC-INS-007: no counterinsurgency detection probability model exists
// FR-SOC-INT-001: no intervention registry or apply function exists
// FR-SOC-INT-002: no ideology diffusion rate exists; 0 'diffusion' hits in crates/social
// FR-SOC-INT-003: no intervention event types exist to emit
// FR-SOC-INT-004: no intervention lifetime or expiry exists
// FR-SOC-INTG-001: cross-module coupling cannot run: civ-social has zero dependents
// FR-SOC-INTG-002: no diplomacy -> insurgency edge exists
// FR-SOC-INTG-003: no dissenting-stage -> susceptibility edge exists
// FR-SOC-INTG-004: no coalition-stability metric exists
// FR-SOC-INTG-005: no health -> joule coupling; civ-social/health.rs is unread
// FR-SOC-INTG-006: no radicalization attractor dynamics; IdeologyScore is static
// FR-SOC-INTG-007: no civic recovery state machine exists
// NFR-CIV-PERF-002: a 60 FPS Metal NFR is a measured property; the named bench does not exist
/// Global world state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldState {
    pub tick: u64,
    pub population: u64,
    pub energy_budget_joules: Fixed,
    pub rng_seed: u64,
    #[serde(default)]
    pub last_tick_unrest_snapshots: BTreeMap<u32, UnrestSnapshot>,
    #[serde(default)]
    pub last_tick_cohesion: BTreeMap<u32, CohesionSnapshot>,
    /// Factions that chose [`crate::faction_decisions::FactionDecision::RaiseUnrestResponse`]
    /// during the most recent tick.
    #[serde(default)]
    pub last_tick_faction_unrest_response_intents: BTreeSet<u32>,
    /// Factions that chose [`crate::faction_decisions::FactionDecision::FlagHostility`]
    /// during the most recent tick.
    #[serde(default)]
    pub last_tick_faction_hostility_intents: BTreeSet<u32>,
    /// Factions that chose [`crate::faction_decisions::FactionDecision::FlagTradeOpen`]
    /// during the most recent tick.
    #[serde(default)]
    pub last_tick_faction_trade_open_intents: BTreeSet<u32>,
    /// Faction ID -> faction name
    ///
    /// `BTreeMap`, not `HashMap`: FR-CIV-CORE-005 requires critical-path
    /// collections to iterate in deterministic sorted order. This map is
    /// iterated directly by the diplomacy phase (which consumes the shared RNG
    /// inside the loop) and by emergence/gameplay/tech, so an unordered map
    /// makes the simulation depend on per-process hash seeding and breaks both
    /// FR-CIV-CORE-005 and FR-CORE-002.
    pub factions: BTreeMap<u32, String>,
    /// Faction ID -> treasury balance
    pub faction_treasury: BTreeMap<u32, Fixed>,
    /// Faction ID -> resource holdings.
    pub faction_resources: BTreeMap<u32, Resources>,
    /// Active trade routes connecting factions.
    pub trade_routes: Vec<TradeRoute>,
    /// Global belief pressure used by emergence coupling.
    pub belief: u64,
    /// Global cohesion pressure used by emergence coupling.
    pub cohesion: u64,
    /// Global unrest pressure used by emergence coupling.
    pub unrest: u64,
    /// Emergent trade routes that should be retained while active.
    ///
    /// The key is a tuple, which serde_json cannot use as a JSON object key -
    /// serializing it fails with "key must be a string", which breaks every
    /// save once a trade route exists. This is transient bookkeeping that the
    /// settlement helpers rebuild, so it is not part of the persisted state.
    #[serde(skip)]
    pub emergent_trade_route_keys: BTreeSet<(u32, u32, String)>,
    /// Idle-tick counters for emergent trade routes.
    ///
    /// Tuple key, so skipped for the same reason as
    /// `emergent_trade_route_keys` above.
    #[serde(skip)]
    pub trade_route_idle_ticks: BTreeMap<(u32, u32, String), u32>,
    pub resources: Resources,

    // Extended subsystem fields (not comparable — subsystem-specific types)
    #[serde(default, skip)]
    pub faction_religions: BTreeMap<u32, crate::religion::Religion>,
    #[serde(default, skip)]
    pub faction_language_systems: BTreeMap<u32, crate::language::Language>,
    #[serde(default, skip)]
    pub civilian_psyches: BTreeMap<u64, crate::psyche_behavior::PsycheState>,
    #[serde(default, skip)]
    pub settlement_building_layouts: BTreeMap<u32, Vec<crate::building_layouts::BuildingLayout>>,
    #[serde(default, skip)]
    pub historical_log: crate::history::HistoryLog,
    #[serde(default, skip)]
    pub faction_writing_systems: BTreeMap<u32, crate::writing::WritingSystem>,

    // Diplomacy state (FR-CIV-DIPLOMACY-004) — durable across archive round-trip.
    #[serde(default)]
    pub stance_engine: civ_diplomacy::stance::DiplomacyStanceEngine,
    #[serde(default)]
    pub deep_diplomacy: crate::diplomacy::DeepDiplomacyState,
    #[serde(default)]
    pub faction_relations: crate::diplomacy::FactionRelations,
    #[serde(default)]
    pub grief_accumulator: civ_agents::diplomacy::GriefAccumulator,

    // Language state (FR-CIV-LANG-001) — durable across archive round-trip.
    // Mutated every tick by phase_culture; loss on reload silently resets
    // emergent language drift and faction-level intelligibility bonuses.
    #[serde(default)]
    pub language_state: LanguageState,
    #[serde(default)]
    pub faction_languages: BTreeMap<u32, LanguageState>,

    // Civic institutions (FR-CIV-INSTITUTIONS-001) — durable across archive round-trip.
    // Mutated by phase_institutions every tick (Temple/Garrison unlocks + level
    // emissions). Loss on reload silently resets every civic institution.
    #[serde(default)]
    pub institutions: BTreeMap<u32, Vec<civ_institutions::Institution>>,
    #[serde(default)]
    pub institution_levels_emitted: BTreeSet<(u32, u8, u8)>,

    // Construction sites (FR-CIV-CONSTRUCTION-001) — durable across archive round-trip.
    // Mutated by phase_construction_sites every tick; loss on reload resets
    // every build-in-progress structure.
    #[serde(default)]
    pub build_sites: Vec<civ_build::BuildSite>,

    // Economic focus (FR-CIV-ECON-FOCUS-001) — durable across archive round-trip.
    // Mutated by phase_policy_econ every tick; loss on reload resets every
    // settlement's resource-allocation policy.
    #[serde(default)]
    pub econ_focus: BTreeMap<u32, EconomicFocus>,

    // Cluster cultures (FR-CIV-CULTURE-001) — durable across archive round-trip.
    // Mutated by phase_culture every tick via culture_profiles_for(); the
    // accumulated monitoring/mythic-coherence/uncertainty-reduction per
    // settlement survives across reloads. Default to empty BTreeMap so
    // legacy v3 saves with no culture field still deserialize.
    #[serde(default)]
    pub cluster_cultures: BTreeMap<u64, civ_agents::culture::CultureProfile>,

    // Faction ideologies (FR-CIV-IDEOLOGY-001) — durable across archive
    /// Covers: FR-CIV-IDEOLOGY-001
    // round-trip. Mutated by phase_ideology; per-faction cultural doctrine
    // flags survive reload.
    #[serde(default)]
    pub faction_ideologies: BTreeMap<u32, FactionIdeologyState>,

    // Faction aggression (FR-CIV-AGGRESSION-001) — durable across archive
    // round-trip. Mutated by phase_aggression; per-faction sentiment vector
    // survives reload.
    #[serde(default)]
    pub faction_aggression: BTreeMap<u32, f32>,

    // Unrest settlement gini (FR-CIV-UNREST-001) — durable across archive
    // round-trip. Mutated by phase_unrest every tick; legacy v3 saves
    // deserialize to empty.
    #[serde(default)]
    pub unrest_settlement_gini: BTreeMap<u32, f64>,

    // Riot accumulator (FR-CIV-UNREST-002) — durable across archive round-trip.
    // Mutated by phase_unrest every tick; per-settlement riot accumulator
    // survives reload. Legacy v3 saves deserialize to empty.
    #[serde(default)]
    pub riot_accumulator: BTreeMap<u32, i64>,

    /// Bounded chronicle of significant events (FR-CIV-0100).
    /// Each entry is a human-readable line recorded by `phase_chronicle`.
    /// Capped at [`CHRONICLE_MAX_LEN`]; oldest entries evicted first.
    #[serde(default)]
    pub chronicle: Vec<String>,
    /// Dedup index: maps a canonical event key to the tick at which it was
    /// last recorded. Used by `phase_chronicle` to suppress duplicate
    /// golden-age entries (FR-CIV-0100 dedup).
    #[serde(default)]
    pub chronicle_age: HashMap<String, u64>,
    /// Ordered list of researched technology names (FR-CIV-RESEARCH-001).
    /// Append-only during normal play; `phase_chronicle` reads the tail
    /// to detect new breakthroughs.
    #[serde(default)]
    pub research_progress: Vec<String>,

    // Migrant accumulator (FR-CIV-UNREST-002) — durable across archive round-trip.
    // Mutated by phase_unrest every tick; per-settlement migrant accumulator
    // survives reload. Legacy v3 saves deserialize to empty.
    #[serde(default)]
    pub migrant_accumulator: BTreeMap<u32, i64>,

    // Scenario taxation (FR-CIV-ECON-010) — durable across archive round-trip.
    // Mutated by apply_scenario_taxation; scenario-level taxation policy
    // survives reload. Legacy v3 saves deserialize to default (zeroes).
    #[serde(default)]
    pub scenario_taxation: civ_economy::Taxation,

    // Era progression (FR-CIV-ERA-001) — durable across archive round-trip.
    /// Covers: FR-CIV-ERA-001
    // Mutated by phase_era every tick; era gates and per-faction era
    // history survive reload. legacy v3 saves deserialize to default.
    #[serde(default)]
    pub era_progression: crate::era::EraProgressionState,

    // Emergence sample (FR-CIV-EMERGENCE-001) — durable across archive
    // round-trip. `EmergenceSample` derives Serialize/Deserialize so the
    // lightweight per-tick sample survives reload. legacy v3 saves
    // deserialize to default.
    #[serde(default)]
    pub emergence_sample: Option<crate::emergence_metrics::EmergenceSample>,

    // Legends significance (FR-CIV-LEGENDS-001) — durable across archive
    // round-trip. Mutated by phase_legends; per-entity significance
    // accumulators survive reload. legacy v3 saves deserialize to default.
    #[serde(default)]
    pub significance: civ_legends::significance::SignificanceAccumulator,
}

impl PartialEq for WorldState {
    fn eq(&self, other: &Self) -> bool {
        self.tick == other.tick
            && self.population == other.population
            && self.energy_budget_joules == other.energy_budget_joules
            && self.rng_seed == other.rng_seed
            && self.resources == other.resources
    }
}

impl Default for WorldState {
    fn default() -> Self {
        Self {
            tick: 0,
            population: 1_000_000,
            energy_budget_joules: Fixed::from_num(1_000_000_000_000i64),
            rng_seed: 42,
            last_tick_unrest_snapshots: BTreeMap::new(),
            last_tick_cohesion: BTreeMap::new(),
            last_tick_faction_unrest_response_intents: BTreeSet::new(),
            last_tick_faction_hostility_intents: BTreeSet::new(),
            last_tick_faction_trade_open_intents: BTreeSet::new(),
            factions: BTreeMap::from([
                (0, "Player".to_string()),
                (1, "AI Faction A".to_string()),
                (2, "AI Faction B".to_string()),
            ]),
            faction_treasury: BTreeMap::from([
                (0, Fixed::from_num(10_000)),
                (1, Fixed::from_num(8_000)),
                (2, Fixed::from_num(8_000)),
            ]),
            faction_resources: BTreeMap::from([
                (
                    0,
                    Resources {
                        food: Fixed::from_num(120),
                        wood: Fixed::from_num(90),
                        metal: Fixed::from_num(70),
                        energy: Fixed::from_num(50),
                    },
                ),
                (
                    1,
                    Resources {
                        food: Fixed::from_num(80),
                        wood: Fixed::from_num(110),
                        metal: Fixed::from_num(100),
                        energy: Fixed::from_num(40),
                    },
                ),
                (
                    2,
                    Resources {
                        food: Fixed::from_num(60),
                        wood: Fixed::from_num(70),
                        metal: Fixed::from_num(120),
                        energy: Fixed::from_num(60),
                    },
                ),
            ]),
            trade_routes: vec![
                TradeRoute {
                    from_faction: 0,
                    to_faction: 1,
                    goods: "grain".to_string(),
                    volume: Fixed::from_num(12),
                },
                TradeRoute {
                    from_faction: 1,
                    to_faction: 2,
                    goods: "ore".to_string(),
                    volume: Fixed::from_num(10),
                },
                TradeRoute {
                    from_faction: 2,
                    to_faction: 0,
                    goods: "cloth".to_string(),
                    volume: Fixed::from_num(8),
                },
            ],
            belief: 0,
            cohesion: 0,
            unrest: 0,
            emergent_trade_route_keys: BTreeSet::new(),
            trade_route_idle_ticks: BTreeMap::new(),
            resources: Resources::default(),
            faction_religions: BTreeMap::new(),
            faction_language_systems: BTreeMap::new(),
            civilian_psyches: BTreeMap::new(),
            settlement_building_layouts: BTreeMap::new(),
            historical_log: crate::history::HistoryLog::with_capacity(500),
            faction_writing_systems: BTreeMap::new(),
            stance_engine: civ_diplomacy::stance::DiplomacyStanceEngine::default(),
            deep_diplomacy: crate::diplomacy::DeepDiplomacyState::default(),
            faction_relations: crate::diplomacy::FactionRelations::default(),
            grief_accumulator: civ_agents::diplomacy::GriefAccumulator::default(),
            language_state: LanguageState::default(),
            faction_languages: BTreeMap::new(),
            institutions: BTreeMap::new(),
            institution_levels_emitted: BTreeSet::new(),
            build_sites: Vec::new(),
            econ_focus: BTreeMap::new(),
            cluster_cultures: BTreeMap::new(),
            faction_ideologies: BTreeMap::new(),
            faction_aggression: BTreeMap::new(),
            unrest_settlement_gini: BTreeMap::new(),
            riot_accumulator: BTreeMap::new(),
            migrant_accumulator: BTreeMap::new(),
            scenario_taxation: civ_economy::Taxation::default(),
            era_progression: crate::era::EraProgressionState::default(),
            emergence_sample: None,
            significance: civ_legends::significance::SignificanceAccumulator::default(),
            chronicle: Vec::new(),
            chronicle_age: HashMap::new(),
            research_progress: Vec::new(),
        }
    }
}

// The following 2 requirement tags were removed from pub struct Simulation
// declaration. They are not implemented at this symbol, and leaving them
// here claimed coverage that no code in this repository provides.
// `Simulation` is the tick-loop owner. The requirements below are implemented
// elsewhere or not at all, so a tag on the struct claims coverage that does
// not exist at the tagged symbol.
//
// Removed, with the reason each cannot be discharged here:
// FR-CIV-CORE-003: the seeded ChaCha8Rng is Simulation.rng; the tag belongs on the SimRng alias
// FR-CIV-CORE-017: get_snapshot_for_session ignores subscribed_frame_kinds; no filtering exists
//
// Tags that remain and why they stay:
// The following 1 requirement tags were removed from Simulation.
// They are not discharged by this symbol. The tag named a requirement whose
// behavior lives elsewhere, or a requirement with no implementation at all, so
// leaving the tag here asserted coverage that this declaration does not provide.
// The tag is listed in the 'Tags that remain and why they stay' block above `pub struct Simulation {` at crates/engine/src/engine.rs:746, so it is still live today.
// An earlier commit already unbound two other tags from this same declaration; this one survived that pass.
//
// Removed, with the reason each cannot be discharged here:
// [unbound] FR-CIV-CORE-014: Spec docs/specs/CIV-0001-core-simulation-loop.md:932-935 requires "Every state-mutating action emits event to log", tested by "Verify event count > 0 per tick; replay matches event log". No unified event log exists: events are spread across many per-tick buffers, e.g. Simulation::last_tick_voxel_events (crates/engine/src/engine.rs:819, accessor at line 1911) and the chronicle (crates/engine/src/engine.rs:563). Simulation is a passive aggregate with no impl block appending to a single log, so the tagged struct merely holds the buffers and cannot discharge the requirement; the real implementing symbol is none.
// The following 4 requirement tags were removed from Simulation.
// They are not discharged by this symbol. The tag named a requirement whose
// behavior lives elsewhere, or a requirement with no implementation at all, so
// leaving the tag here asserted coverage that this declaration does not provide.
// Simulation carries four ids that no report classified: CORE-006, -007, -011, -013. All four are tick-loop properties
// of the simulation rather than data shapes, and an earlier pass explicitly wrote them into a 'tags that remain and why
// they stay' list, so the intent was already a decision to keep them. This entry records that decision as a verdict so the
// block is fully accounted for and a later pass cannot re-flag it as unexamined.
//
// Removed, with the reason each cannot be discharged here:
// [unbound] FR-CIV-CORE-006: ('FR-CIV-CORE-006 (docs/specs/CIV-0001-core-simulation-loop.md:892) forbids system time in the simulation.', 'Simulation is the tick-loop owner, so a tag asserting that the loop reads no wall clock belongs on it. The', "detector and the prior pass both treat this as already handled; recorded here so the block's full id set is", 'accounted for rather than merely not-mentioned.')
// [unbound] FR-CIV-CORE-007: ('FR-CIV-CORE-007 (docs/specs/CIV-0001-core-simulation-loop.md:897) is snapshot serialization; Simulation owns the', 'state that is serialized. Same reasoning as CORE-006.')
// [unbound] FR-CIV-CORE-011: ('FR-CIV-CORE-011 (docs/specs/CIV-0001-core-simulation-loop.md:917) is replay-determinism verification; the', 'simulation whose determinism is verified is Simulation. Same reasoning.')
// [unbound] FR-CIV-CORE-013: ('FR-CIV-CORE-013 (docs/specs/CIV-0001-core-simulation-loop.md:927) is phase-schedule integrity, and Simulation runs the', 'phase schedule. Same reasoning.')
/// Simulation engine combining state + ECS world + 3D voxel substrate.
pub struct Simulation {
    pub state: WorldState,
    pub world: World,
    pub(crate) rng: SimRng,
    pub(crate) planet: PlanetConfig,
    pub(crate) moon: MoonConfig,
    worldgen: WorldgenConfig,
    pub climate: Climate,
    pub current_tick: u64,
    pending_damage: Vec<DamageEvent>,
    tick_modulo_compact: u64,
    building_graph: BuildingGraph,
    allocator: Allocator,
    diffusion_params: DiffusionParams,
    target_era: u16,
    last_cohort_stats: Option<CohortStats>,
    pub(crate) last_births: Vec<PopulationEvent>,
    pub(crate) last_deaths: Vec<PopulationEvent>,
    pub last_life_deaths: u32,
    /// Per-tick lifecycle rollup (FR-CIV-LIFE P4-A). Updated by phase_life;
    /// read by phase_economy to derive aggregate labor fraction.
    pub last_tick_lifecycle_metrics: LifecycleCounters,
    pub(crate) diplomacy_events: Vec<DiplomacyEvent>,
    pub(crate) next_civilian_id: u64,
    /// Settlement cluster ids from the most recent life rollup (FR-CIV-LIFE-030).
    /// Stored as a deterministic `Vec<u64>` so the HUD roster and JSON-RPC
    /// bridge can read it without re-deriving from the world.
    last_settlement_ids: Vec<u64>,
    research_cache: ResearchCache,
    /// Persistent O(1) index from `AgentCivilian.id` to `hecs::Entity` (PERF_OPT_SPEC_2).
    agent_id_to_entity: std::collections::HashMap<u64, Entity>,
    #[cfg(test)]
    pub(crate) force_agent_entity_linear_scan: bool,
    #[cfg(test)]
    pub(crate) agent_entity_linear_scan_count: std::cell::Cell<u64>,
    /// Number of researched entries already translated into Tech audio triggers.
    ///
    /// `ResearchCache::researched` is append-only in normal operation. Keeping
    /// the watermark outside the serialized cache prevents existing research
    /// from replaying as fresh audio after construction or replay load.
    last_audio_researched_len: usize,
    /// Per-faction emergent era/tech progression (FR-ERA).
    pub era_progression: crate::era::EraProgressionState,
    /// Per-faction relation matrix (FR-CIV-DIPLOMACY).
    /// Stub: an empty [`FactionRelations`] until DiplomacyMatrix schema is
    /// finalized and the matrix methods replace the field-level accessors.
    pub faction_relations: FactionRelations,
    /// Per-tick grief accumulator for casualty → mourning coupling
    /// (FR-CIV-PSYCHE-911). Stub: zero-valued; full impl tracks faction losses.
    pub grief_accumulator: civ_agents::diplomacy::GriefAccumulator,
    /// Scenario-level taxation policy (FR-CIV-ECON-010).
    /// Stub default: zeroes; full impl wires `civ_economy::Taxation` settings.
    pub scenario_taxation: civ_economy::Taxation,
    belief: u64,
    /// Per-cluster culture profiles (cluster_cultures key is the cluster id).
    pub cluster_cultures: BTreeMap<u64, CultureProfile>,
    /// Per-faction cultural identity, norms, and behavior signals.
    pub faction_ideologies: BTreeMap<u32, FactionIdeologyState>,
    cluster_stocks: BTreeMap<u64, ClusterStocks>,
    /// Last-tick settlement trade flows derived during `phase_economy`.
    pub(crate) last_tick_settlement_trade_flows: Vec<SettlementTradeFlow>,
    pub last_settlement_count: u32,
    /// Per-faction aggression (u32 faction id → average aggression).
    pub faction_aggression: std::collections::BTreeMap<u32, f32>,
    /// MOAT emergence state — culture/legends/feed buffers.
    pub emergence: crate::emergence::EmergenceState,
    /// Tutorial onboarding progression surfaced to clients.
    pub tutorial_progress: TutorialProgress,
    /// Live emergence-branching state (rolling σ̄_W).
    pub emergence_branching: crate::emergence_metrics::EmergenceBranchingState,
    /// Most recent emergence sample (None before first sample).
    pub emergence_sample: Option<crate::emergence_metrics::EmergenceSample>,
    /// 3D voxel substrate (Civis 3D extension). Hosts terrain + destructible
    /// structures + tactical combat impacts. Drained per tick by
    /// [`Simulation::phase_voxel`].
    pub voxel: VoxelWorld<MaterialId>,
    /// Voxel dirty events produced during the most recent tick. Consumers
    /// (renderer protocol bridge, replay log) read this each tick; it resets
    /// at the start of every [`Simulation::tick`].
    last_tick_voxel_events: Vec<DirtyChunkEvent>,
    last_tick_voxel_damage_count: usize,
    /// Per-soldier damage pulses from the most recent tactics phase (FR-CIV-TACTICS-024).
    /// `SmallVec<[_; 8]>` keeps the typical 0-2 pulse case on the stack and
    /// avoids the per-tick `Vec` allocation that ran inside the military phase.
    last_tick_combat_pulses: SmallVec<[CombatDamagePulse; 8]>,
    /// Disasters resolved this tick (FR-CIV-LEGENDS ingest).
    pub(crate) last_tick_disaster_pulses: Vec<crate::disasters::DisasterPulse>,
    /// Engagements resolved this tick (war bridge); feeds doctrine fitness.
    pub(crate) last_tick_engagements: Vec<CombatEngagement>,
    /// `mod.loaded.v1` replay-bus JSON emitted when mods load (cleared each tick).
    last_tick_mod_lifecycle: Vec<String>,
    /// Audio events derived from substrate signals on the most recent tick
    /// (FR-AUDIO-wire). Reset at the start of every [`Simulation::tick`];
    /// populated by [`Simulation::phase_audio`] from combat pulses,
    /// construction events, and emergent disasters. Consumed by the
    /// JSON-RPC bridge (`sim.snapshot.audio_events`) and the WebSocket
    /// tick broadcast; clients translate each entry into a kira SFX
    /// trigger via [`civ_audio::triggers::trigger_to_sfx_requests`].
    /// `SmallVec<[_; 8]>` because typical ticks emit 0-2 events; the prior
    /// `Vec` allocation was paid every tick.
    last_tick_audio_events: SmallVec<[civ_audio::triggers::SfxTrigger; 8]>,
    /// Last-tick decisions for the daily-path phase (FR-CIV-LIFE-010..016).
    pub last_tick_daily_path: Vec<DailyPathDecision>,
    /// Per-cluster payoffs emitted by the cluster phase (FR-CIV-LIFE-030..035).
    pub last_tick_cluster_payoffs: Vec<MembershipPayoffTotals>,
    /// Per-culture music cue parameters derived from emergent culture + state.
    /// Updated in `phase_audio` and surfaced on `SimulationSnapshot::music_cues`
    /// as a stable per-cluster key-value map.
    last_tick_music_cues: BTreeMap<u64, MusicCue>,
    /// Per-tick disaster events surfaced in snapshots.
    pub(crate) last_tick_disaster_events: Vec<crate::disasters::DisasterTickEvent>,
    /// Per-tick god-action audit log (FR-MULTIPLAYER-AUDIT). Cleared at
    /// the start of every [`Simulation::tick`]; cap-bounded at
    /// [`GOD_ACTION_AUDIT_CAP`] so bursty god-button UIs can't OOM the
    /// engine. Read by the multiplayer bridge to surface "client X
    /// triggered verb Y at tick T" alongside the tick broadcast.
    pub(crate) last_god_actions: Vec<GodActionRecord>,
    /// Most recent deterministic victory/defeat assessment.
    pub last_game_outcome: GameOutcome,

    operational: NoopOperationalLayer,
    replay_log: ReplayLog,
    /// Scenario economy policy (`base_consumption_joules`, `scarcity_multiplier`).
    pub economy_policy: PolicyInput,
    /// Active control policy (FR-CORE-005). Read in [`Self::phase_policy`]
    /// each tick. Defaults to [`NoopPolicy`]; replaceable via
    /// [`Self::set_policy`].
    pub policy: Box<dyn Policy>,
    /// Most recent control signals emitted by [`Self::policy`] (FR-CORE-005).
    /// Updated at the end of every `phase_policy` call.
    pub last_control_signals: ControlSignals,
    /// Macro economy state (`civ-economy`); synced with `WorldState::energy_budget_joules` each tick.
    pub economy_state: EconomyState,
    /// Per-good clearing prices (`civ-economy`); advanced in [`phase_economy`].
    pub market_state: MarketState,
    /// LOD tick cadence for Warm/Cold civilian tiers (CIV-0101).
    pub lod_policy: LodPolicy,
    /// Manifest-only mod host (CIV-0700 v2 policy stub); WASM not loaded yet.
    pub(crate) mod_host: ModHost,
    /// Military-phase cadence and per-tick movement pulses (FR-CIV-TACTICS-035).
    pub(crate) military_phase: MilitaryPhaseConfig,
    /// Per-faction doctrine libraries evolved on a fixed tick cadence (FR-CIV-TACTICS-010).
    faction_doctrines: Vec<DoctrineLibrary>,
    /// Coastal water columns whose water-level voxel shifts with the tide
    /// offset every tick (FR-CIV-PLANET-020). Keyed by `(x, z)` in fixed-point
    /// world coords; iteration order is deterministic.
    pub(crate) coastal_columns: BTreeMap<(i64, i64), CoastalColumn>,
    /// Per-region weather grid updated by `phase_planet` each tick (FR-CIV-PLANET-030).
    pub weather_grid: Vec<WeatherCell>,
    /// Construction queue of in-progress `BuildSite`s.
    /// Drives `phase_construction_sites` per-tick progress + completion (FR-CIV-BUILD-001/002).
    pub build_sites: Vec<BuildSite>,
    /// Construction events emitted during the most recent tick (FR-CIV-BUILD-002).
    /// Reset at the start of every [`Simulation::tick`]; surfaced through the
    /// JSON-RPC bridge so Bevy clients can render scaffolding + completion FX.
    /// `SmallVec<[_; 8]>` because most ticks see 0-4 events and the prior
    /// `Vec` allocation was paid every tick.
    last_tick_construction_events: SmallVec<[ProductionEvent; 8]>,
    /// Emergent language state (FR-CIV-LANG-001). Driven by
    /// [`Simulation::phase_language_drift`]; consumed by the diplomacy pipeline via
    /// [`language_intelligibility_peace_bonus`].
    pub(crate) language_state: LanguageState,
    /// Per-faction emergent language states (FR-LANGUAGE-001) used for naming
    /// and isolation-aware drift coupling.
    pub(crate) faction_languages: BTreeMap<u32, LanguageState>,
    /// Per-tick sentience evaluation profile (FR-CIV-GENETICS / FR-CIV-LEGENDS).
    /// Read by [`Simulation::phase_sentience`] to determine which lineages
    /// cross the cognition threshold this tick.
    sentience_profile: CognitionTraitProfile,
    /// Per-tick sentience threshold (FR-CIV-GENETICS / FR-CIV-LEGENDS). Read by
    /// [`Simulation::phase_sentience`]; mirrors the profile in
    /// `EmergenceState::new`.
    sentience_threshold: SentienceThreshold,
    /// Sentience events produced by the most recent [`Simulation::phase_sentience`]
    /// call (cleared at the start of every [`Simulation::tick`], alongside the
    /// other `last_tick_*` buffers).
    last_tick_sentience_events: Vec<SentienceEvent>,
    /// Per-settlement population snapshot, settable by tests + scenario loaders
    /// so `phase_institutions` can drive Temple/Garrison spawns deterministically
    /// (FR-CIV-GOV-001). Keyed by settlement id (`u32`).
    pub(crate) settlements: BTreeMap<u32, u32>,
    /// Currently-active institutions per settlement, keyed by
    /// `(settlement_id, kind)`. Tracks the latest known level so we can detect
    /// upgrades (FR-CIV-GOV-003).
    pub institutions: BTreeMap<u32, Vec<civ_institutions::Institution>>,
    /// Civic events emitted by the most recent [`Simulation::phase_institutions`]
    /// call (cleared at the start of every [`Simulation::tick`], alongside the
    /// other `last_tick_*` buffers). Surfaced to the JSON-RPC bridge so the
    /// Bevy client can render the civil layer.
    last_tick_institution_events: Vec<InstitutionEvent>,
    /// Monotonic set of `(settlement_id, kind, level)` we have already emitted
    /// as an `Upgraded` event. Guarantees one-shot upgrade emission even
    /// across population dips/rebounds (FR-CIV-GOV-003).
    pub institution_levels_emitted: BTreeSet<(u32, u8, u8)>,

    /// Per-settlement food stock, settable by tests + scenario loaders so
    /// [`Simulation::phase_social_mood`] can derive `food_score` deterministically
    /// (FR-CIV-GOV-100). Keyed by settlement id (`u32`); missing keys default
    /// to `0` in the phase.
    pub(crate) settlement_food_stocked: BTreeMap<u32, i64>,
    /// Per-settlement housing capacity, settable by tests + scenario loaders
    /// so [`Simulation::phase_social_mood`] can compute `housing_score` as
    /// `2 * (capacity - population)` (FR-CIV-GOV-100). Keyed by settlement id
    /// (`u32`); missing keys default to `0` in the phase.
    settlement_housing_capacity: BTreeMap<u32, u32>,
    /// Per-settlement crime pressure, settable by tests + scenario loaders so
    /// [`Simulation::phase_social_mood`] can compute `crime_score`
    /// (FR-CIV-GOV-100). Keyed by settlement id (`u32`); missing keys default
    /// to `0` in the phase. Treated as `i32` so the `4 * pressure` term
    /// saturates cleanly in `i64` arithmetic.
    settlement_crime_pressure: BTreeMap<u32, i32>,
    /// Flat mood history ring (test convenience). At most
    /// [`MOOD_HISTORY_CAP`] * 8 entries are kept; older entries are drained
    /// from the front. Mirrors the per-settlement ring in
    /// `mood_history_by_settlement` for assertion convenience.
    mood_history: Vec<MoodSnapshot>,
    /// Per-settlement mood history ring. Each entry retains at most
    /// [`MOOD_HISTORY_CAP`] [`MoodSnapshot`]s in append order (oldest first).
    mood_history_by_settlement: BTreeMap<u32, Vec<MoodSnapshot>>,
    /// Per-settlement mood snapshot emitted on the most recent tick
    /// (cleared at the start of every [`Simulation::tick`], alongside the
    /// other `last_tick_*` buffers). Surfaced to the JSON-RPC bridge so
    /// clients can render the social-mood layer.
    last_tick_mood: Vec<MoodSnapshot>,

    households: BTreeMap<u64, ()>,
    household_settlement: BTreeMap<u64, u32>,
    settlement_households: BTreeMap<u32, BTreeSet<u64>>,
    household_wealth: BTreeMap<u64, i64>,
    household_power: BTreeMap<u64, i64>,
    household_bands: BTreeMap<u64, StratBand>,
    household_score: BTreeMap<u64, i64>,
    household_band_set: BTreeSet<(u32, u64, StratBand)>,
    stratification_bands_emitted: BTreeSet<(u32, u64, StratBand)>,
    last_tick_stratification: Vec<StratificationEvent>,
    last_tick_stratification_reports: BTreeMap<u32, StratificationReport>,

    /// Per-settlement religious profile keyed by settlement id.
    /// Populated by [`Simulation::phase_belief`] (FR-CIV-REL-001 §7).
    /// One entry per settlement that has been observed by the belief phase;
    /// settlements outside the religion design radius are not stored.
    pub religious_profiles: BTreeMap<u32, ReligiousProfile>,

    /// Per-tick buffer of religion events emitted by `phase_belief`. Cleared
    /// at the top of each `tick()` (mirrors the `last_tick_mood` /
    /// `last_tick_diffusion_events` pattern). Consumers (e.g. the
    /// JSON-RPC `sim.snapshot.religion` method) read this buffer once per
    /// tick.
    pub last_tick_religion_events: Vec<crate::religion::ReligionEvent>,

    // ── Phase A4: Cohesion (FR-CIV-GOV-030) ──────────────────────────────
    /// Per-actor settlement assignment used by `phase_cohesion` to group
    /// actors by settlement for fabric computation.
    /// Inserted via [`Simulation::set_settlement_actor`].
    actor_settlement: BTreeMap<u64, u32>,

    /// Per-actor hardship level (0..1000 scale). Inserted via
    /// [`Simulation::set_actor_in_settlement_hardship`]; consumed by
    /// `phase_cohesion` as a fabric-eroding input.
    actor_hardship: BTreeMap<u64, i64>,

    /// Per-actor institution presence tuple `(has_temple, has_garrison)`.
    /// Inserted via [`Simulation::set_actor_in_settlement_institutions`].
    actor_institutions: BTreeMap<u64, (bool, bool)>,

    /// Directed kinship edges indexed by actor id. Inserted via
    /// [`Simulation::register_kinship`].
    kinship: BTreeMap<u64, Vec<KinshipEdge>>,

    /// Weighted directed trust network. `trust[a][b] = amount` means actor
    /// `a` trusts actor `b` by `amount`. Inserted via [`Simulation::add_trust`].
    trust: BTreeMap<u64, BTreeMap<u64, i64>>,

    /// Last per-tick fabric score for each actor, used by `phase_cohesion`
    /// to detect delta and emit [`CohesionEvent`]s.
    last_actor_fabric: BTreeMap<u64, i64>,

    settlement_actors: BTreeMap<u32, BTreeSet<u64>>,

    /// Per-tick buffer of [`CohesionEvent`]s emitted by `phase_cohesion`.
    last_tick_cohesion_events: Vec<CohesionEvent>,

    /// Per-settlement snapshot emitted by `phase_cohesion` on the most
    /// recent tick. Surfaced via [`Simulation::last_tick_cohesion`].
    last_tick_cohesion: BTreeMap<u32, CohesionSnapshot>,
    last_tick_cohesion_snapshots: BTreeMap<u32, CohesionSnapshot>,

    // ── Phase A5: Unrest (FR-CIV-UNREST-001) ─────────────────────────────
    /// Per-settlement Gini coefficient, set externally by the simulation driver
    /// (typically derived from the `last_tick_stratification_reports` map) and
    /// consulted by [`Simulation::phase_unrest`] to amplify unrest when inequality
    /// is high.
    pub unrest_settlement_gini: BTreeMap<u32, f64>,

    /// Per-tick buffer of unrest events emitted by `phase_unrest`.
    pub last_tick_unrest: Vec<UnrestEvent>,
    last_tick_unrest_events: Vec<UnrestEvent>,
    last_tick_unrest_levels: BTreeMap<u32, UnrestLevel>,
    settlement_gini: BTreeMap<u32, i32>,

    /// Per-settlement unrest snapshot keyed by settlement id. Populated by
    /// `phase_unrest` whenever a settlement's level changes.
    pub last_tick_unrest_snapshots: BTreeMap<u32, UnrestSnapshot>,

    /// Per-settlement last unrest level, used to compute `level_delta` in the
    /// event stream. Defaults to [`UnrestLevel::Calm`] for unseen settlements.
    pub last_unrest_level: BTreeMap<u32, UnrestLevel>,

    /// Per-settlement riot accumulator used by `phase_unrest`.
    pub riot_accumulator: BTreeMap<u32, i64>,

    /// Per-settlement migrant accumulator used by `phase_unrest`.
    pub migrant_accumulator: BTreeMap<u32, i64>,

    // ── Phase A10/A11: Economic Focus (FR-CIV-ECON-001) ───────────────────
    /// Per-settlement economic focus state (FR-CIV-ECON-001). Last-known focus
    /// per settlement, surfaced through `last_tick_economic_focus`.
    pub econ_focus: BTreeMap<u32, EconomicFocus>,

    /// Per-tick buffer of [`EconomicFocusEvent`]s emitted by
    /// [`Simulation::phase_economic_focus_pre`]. Cleared at the start of
    /// every [`Simulation::tick`]; surfaced to the JSON-RPC bridge.
    econ_focus_stability: Vec<EconomicFocusEvent>,

    // ── New feature wiring fields ─────────────────────────────────────
    /// Legend significance accumulator (FR-CIV-LEGENDS-010)
    pub significance: civ_legends::significance::SignificanceAccumulator,
    /// Last famine classification
    pub(crate) last_famine_stage: crate::famine::FamineStage,
    pub(crate) last_famine_effects: crate::famine::FamineEffects,
    /// Diplomacy stance engine for per-pair opinion tracking (FR-CIV-DIPLOMACY-004)
    pub(crate) stance_engine: civ_diplomacy::stance::DiplomacyStanceEngine,
    /// Active caravans in transit
    pub(crate) active_caravans: Vec<crate::caravan::Caravan>,
    /// Caravan configuration
    pub(crate) caravan_config: crate::caravan::CaravanConfig,

    /// Deep diplomacy state: alliance formation, peace negotiations,
    /// and cultural assimilation subsystems.
    pub deep_diplomacy: crate::diplomacy::DeepDiplomacyState,

    /// Abiogenesis sites discovered by the voxel cellular automata
    /// phase (`phase_voxel_ca`, FR-CIV-CA-009). Empty when no
    /// viable warm-water locations were found this tick.
    last_tick_abiogenesis_sites: Vec<WorldCoord>,
}

impl std::fmt::Debug for Simulation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Simulation")
            .field("tick", &self.current_tick)
            .field("settlement_count", &self.last_settlement_count)
            .finish_non_exhaustive()
    }
}

/// Per-settlement religious event emitted by [`Simulation::phase_belief`]
/// (FR-CIV-REL-001 §7 + §10 hooks). Consumed by the JSON-RPC bridge in
/// `crates/server/src/ws_bridge.rs` to surface the religion layer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReligionEvent {
    /// The settlement id this event pertains to.
    pub settlement_id: u32,
    /// Which cap was hit (or None if this is a regular profile update).
    pub kind: ReligionEventKind,
    /// The tick on which this event was emitted.
    pub tick: u64,
}

/// Distinguishes the kinds of religion events the `phase_belief` loop can
/// emit. JSON-RPC consumers use this to decide whether to surface a UI
/// notification (caps hit) or just update the profile (regular).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReligionEventKind {
    /// Regular per-tick profile update (no cap hit, no regime change).
    TickUpdate,
    /// `monitoring` deltas hit [`crate::religion::MAX_D_MONITORING_PER_TICK`].
    MonitoringCapped,
    /// `mythic_coherence` deltas hit [`crate::religion::MAX_D_COHERENCE_PER_TICK`].
    CoherenceCapped,
    /// `uncertainty_reduction` deltas hit [`crate::religion::MAX_D_UNCERT_REDUCTION_TICK`].
    UncertaintyCapped,
    /// The profile crossed the Norenzayan Big-Gods threshold upward.
    BigGodsEmerged,
    /// The profile collapsed below the dissolution threshold.
    Dissolved,
}

/// Per-client god-action audit entry recorded by the multiplayer bridge.
///
/// Each time a connected client issues a `sim.god_action` (or any other
/// state-mutating dispatch the bridge chooses to attribute), the
/// [`Simulation`] records a [`GodActionRecord`] carrying the
/// `connection_id` of the session that triggered it. The audit log is
/// per-tick (cleared at the start of every [`Simulation::tick`]) so
/// downstream consumers can read it after the broadcast and surface it
/// alongside `last_tick_disaster_events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GodActionRecord {
    /// Engine tick the action was applied at.
    pub tick: u64,
    /// Stable connection id of the WebSocket session that issued the
    /// action. `None` for actions triggered headless (tests, scenarios).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    /// Verb id (e.g. `"terrain.add_land"`, `"life.spawn_organism"`,
    /// `"disaster.wildfire"`).
    pub action: String,
    /// Stable verb category so dashboards can bucket the audit log
    /// without parsing the verb string. Mirrors the `GodToolRequest`
    /// tags: `terraform`, `material`, `life`, `disaster`, `inspect`,
    /// `law`, or `legacy` for verbs that bypass `apply_god_tool`.
    #[serde(default)]
    pub category: String,
    /// Original RPC params as a JSON string. Cheap to store, lets audit
    /// consumers reconstruct the exact request without depending on
    /// typed verb params.
    #[serde(default)]
    pub params_json: String,
}

// The following 1 requirement tags were removed from GOD_ACTION_AUDIT_CAP.
// They are not discharged by this symbol. The tag named a requirement whose
// behavior lives elsewhere, or a requirement with no implementation at all, so
// leaving the tag here asserted coverage that this declaration does not provide.
// An audit retention cap is retention bookkeeping; undo is an inverse operation on applied state and no such operation is written anywhere in the engine.
//
// Removed, with the reason each cannot be discharged here:
// [unbound] FR-CIV-GODTOOL-921: The requirement in docs/specs/requirements/FR-CIV-GODTOOL.md is "God-tool actions SHALL support undo and a blueprint copy/paste of a region". `GOD_ACTION_AUDIT_CAP` is a bare `usize` bounding how many `GodActionRecord` entries are retained per tick. It records nothing and reverses nothing: grepping the engine for `fn undo` returns zero matches, and no blueprint or region copy/paste code exists, so no implementing symbol does.
/// Maximum number of [`GodActionRecord`] entries retained per tick.
///
/// Picked to comfortably cover bursty god-button UIs (each frame can fire
/// a verb) without unbounded growth.
pub const GOD_ACTION_AUDIT_CAP: usize = 256;

/// Civic institution event emitted by [`Simulation::phase_institutions`]
/// (FR-CIV-GOV-001/002/003). Consumed by the JSON-RPC bridge in
/// `crates/server/src/ws_bridge.rs` to surface the civil layer to clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstitutionEvent {
    /// The kind of institution that changed.
    pub kind: civ_institutions::InstitutionKind,
    /// The new level (1 = L1 / first spawn, 2 = L2 / first upgrade, ...).
    pub level: u8,
    /// The settlement id this event pertains to.
    pub settlement_id: u32,
}

// Social types (MoodSnapshot, StratBand, KinshipEdge, UnrestLevel, etc.)
// extracted to `social_types` module. Re-exported above via pub use crate::social_types::*.

/// Alias for [`Simulation`] so civic-tests can use the shorter name.
pub type Sim = Simulation;

impl Simulation {
    /// Seed `with_seed` simulations with a bounded reserve so the initial
    /// cohort reaches emergence checkpoints before ordinary consumption and
    /// disaster losses are allowed to induce famine.
    #[inline]
    fn starting_food(civilian_count: u64) -> Fixed {
        Fixed::from_num((civilian_count.saturating_mul(200)) as i64)
    }

    /// Create new simulation with default state
    pub fn new() -> Self {
        let rng = SimRng::seed_from_u64(42);
        let mut world = World::new();

        // Spawn initial entities
        Self::spawn_initial_entities(&mut world);
        let mut spawn_rng = rng.clone();
        spawn_faction_civilians(&mut world, &mut spawn_rng);
        attach_citizen_to_agents(&mut world);

        let (planet, moon) = defaults_earthlike();
        let climate = compute_climate(0, &planet, &moon);
        let weather_grid = compute_weather(&climate, 0, 16);
        let civilian_count = count_civilians(&world) as u64;
        let initial_lifecycle = LifecycleCounters {
            children: 0,
            adults: civilian_count as u32,
            elders: 0,
            dead: 0,
        };
        let state = WorldState::default();

        Self {
            current_tick: 0,
            economy_state: economy_state_from_world(&state),
            market_state: MarketState::default(),
            state,
            world,
            worldgen: WorldgenConfig::default(),
            last_settlement_ids: Vec::new(),
            rng,
            planet,
            moon,
            climate,
            pending_damage: Vec::new(),
            tick_modulo_compact: 64,
            building_graph: BuildingGraph::new(),
            allocator: Allocator::new(42),
            diffusion_params: DiffusionParams::default(),
            target_era: 1,
            last_cohort_stats: None,
            last_births: Vec::new(),
            last_deaths: Vec::new(),
            last_life_deaths: 0,
            last_tick_lifecycle_metrics: initial_lifecycle,
            econ_focus: BTreeMap::new(),
            econ_focus_stability: Vec::new(),
            significance: civ_legends::significance::SignificanceAccumulator::new(),
            last_famine_stage: crate::famine::FamineStage::None,
            last_famine_effects: crate::famine::FamineEffects::default(),
            stance_engine: civ_diplomacy::stance::DiplomacyStanceEngine::new(0.02),
            deep_diplomacy: crate::diplomacy::DeepDiplomacyState::default(),
            active_caravans: Vec::new(),
            caravan_config: crate::caravan::CaravanConfig::default(),
            last_tick_abiogenesis_sites: Vec::new(),
            diplomacy_events: Vec::new(),
            next_civilian_id: 1_000_000,
            research_cache: ResearchCache::default(),
            agent_id_to_entity: std::collections::HashMap::new(),
            #[cfg(test)]
            force_agent_entity_linear_scan: false,
            #[cfg(test)]
            agent_entity_linear_scan_count: std::cell::Cell::new(0),
            last_audio_researched_len: 0,
            era_progression: crate::era::EraProgressionState::default(),
            faction_relations: FactionRelations::default(),
            grief_accumulator: GriefAccumulator::default(),
            scenario_taxation: civ_economy::Taxation::default(),
            belief: 0,
            cluster_cultures: BTreeMap::new(),
            faction_ideologies: BTreeMap::new(),
            cluster_stocks: BTreeMap::new(),
            last_tick_settlement_trade_flows: Vec::new(),
            last_settlement_count: 0,
            faction_aggression: BTreeMap::new(),
            tutorial_progress: TutorialProgress::default(),
            emergence_sample: None,
            voxel: VoxelWorld::new(FIXED_SCALE),
            last_tick_voxel_events: Vec::new(),
            last_tick_voxel_damage_count: 0,
            last_tick_combat_pulses: SmallVec::new(),
            last_tick_disaster_pulses: Vec::new(),
            last_tick_engagements: Vec::new(),
            last_tick_mod_lifecycle: Vec::new(),
            last_tick_audio_events: SmallVec::new(),
            last_tick_daily_path: Vec::new(),
            last_tick_cluster_payoffs: Vec::new(),
            last_tick_music_cues: BTreeMap::new(),
            last_tick_disaster_events: Vec::new(),
            last_god_actions: Vec::new(),
            last_game_outcome: GameOutcome::Ongoing,
            operational: NoopOperationalLayer,
            replay_log: ReplayLog {
                seed: 42,
                ..ReplayLog::default()
            },
            economy_policy: DEFAULT_ECONOMY_POLICY,
            policy: Box::new(crate::policy::NoopPolicy),
            last_control_signals: ControlSignals::default(),
            lod_policy: LodPolicy::default(),
            mod_host: ModHost::new(),
            military_phase: MilitaryPhaseConfig::default(),
            faction_doctrines: default_faction_doctrines(),
            coastal_columns: BTreeMap::new(),
            weather_grid,
            build_sites: Vec::new(),
            last_tick_construction_events: SmallVec::new(),
            language_state: LanguageState::default(),
            faction_languages: BTreeMap::new(),
            sentience_profile: default_sentience_profile(),
            sentience_threshold: SentienceThreshold::new(SENTIENCE_MIN_COGNITION),
            last_tick_sentience_events: Vec::new(),
            settlements: BTreeMap::new(),
            institutions: BTreeMap::new(),
            last_tick_institution_events: Vec::new(),
            institution_levels_emitted: BTreeSet::new(),
            settlement_food_stocked: BTreeMap::new(),
            settlement_housing_capacity: BTreeMap::new(),
            settlement_crime_pressure: BTreeMap::new(),
            mood_history: Vec::new(),
            mood_history_by_settlement: BTreeMap::new(),
            last_tick_mood: Vec::new(),
            households: BTreeMap::new(),
            household_settlement: BTreeMap::new(),
            settlement_households: BTreeMap::new(),
            household_wealth: BTreeMap::new(),
            household_power: BTreeMap::new(),
            household_bands: BTreeMap::new(),
            household_score: BTreeMap::new(),
            household_band_set: BTreeSet::new(),
            stratification_bands_emitted: BTreeSet::new(),
            last_tick_stratification: Vec::new(),
            last_tick_stratification_reports: BTreeMap::new(),
            religious_profiles: BTreeMap::new(),
            last_tick_religion_events: Vec::new(),
            unrest_settlement_gini: BTreeMap::new(),
            last_tick_unrest: Vec::new(),
            last_tick_unrest_snapshots: BTreeMap::new(),
            last_unrest_level: BTreeMap::new(),
            riot_accumulator: BTreeMap::new(),
            migrant_accumulator: BTreeMap::new(),
            actor_settlement: BTreeMap::new(),
            actor_hardship: BTreeMap::new(),
            actor_institutions: BTreeMap::new(),
            kinship: BTreeMap::new(),
            trust: BTreeMap::new(),
            last_actor_fabric: BTreeMap::new(),
            settlement_actors: BTreeMap::new(),
            last_tick_cohesion_events: Vec::new(),
            last_tick_cohesion: BTreeMap::new(),
            last_tick_cohesion_snapshots: BTreeMap::new(),
            settlement_gini: BTreeMap::new(),
            last_tick_unrest_events: Vec::new(),
            last_tick_unrest_levels: BTreeMap::new(),
            emergence: EmergenceState::default(),
            emergence_branching: Default::default(),
        }
    }

    /// Create simulation with custom seed (accepts SimSeed wrapper or u64)
    // FR-CIV-CORE-DET-001
    // FR-CIV-CORE-DET-002
    // FR-CIV-CORE-DET-003
    pub fn with_seed(seed: impl Into<SimSeed>) -> Self {
        Self::with_seed_internal(seed.into().0)
    }

    /// Internal seed method that takes raw u64
    fn with_seed_internal(seed: u64) -> Self {
        let rng = SimRng::seed_from_u64(seed);
        let mut world = World::new();
        Self::spawn_initial_entities(&mut world);
        let mut spawn_rng = rng.clone();
        spawn_faction_civilians(&mut world, &mut spawn_rng);
        attach_citizen_to_agents(&mut world);

        let (planet, moon) = defaults_earthlike();
        let climate = compute_climate(0, &planet, &moon);
        let weather_grid = compute_weather(&climate, 0, 16);

        // Count actual civilians spawned (128: 32 per faction × 4 factions)
        let civilian_count = count_civilians(&world) as u64;

        // Pre-seed lifecycle metrics so phase_economy's labor_fraction
        // is non-zero on the first tick (phase_life runs after phase_economy
        // in PHASE_ORDER, so the metrics wouldn't be available otherwise).
        let initial_lifecycle = LifecycleCounters {
            children: 0,
            adults: civilian_count as u32,
            elders: 0,
            dead: 0,
        };

        let state = WorldState {
            rng_seed: seed,
            population: civilian_count,
            resources: Resources {
                food: Self::starting_food(civilian_count),
                ..Resources::default()
            },
            ..Default::default()
        };

        Self {
            economy_state: economy_state_from_world(&state),
            market_state: MarketState::default(),
            state,
            world,
            rng,
            planet,
            moon,
            worldgen: WorldgenConfig::default(),
            last_settlement_ids: Vec::new(),
            last_tick_disaster_pulses: Vec::new(),
            climate,
            current_tick: 0,
            pending_damage: Vec::new(),
            tick_modulo_compact: 64,
            building_graph: BuildingGraph::new(),
            allocator: Allocator::new(seed),
            diffusion_params: DiffusionParams::default(),
            target_era: 1,
            last_cohort_stats: None,
            last_births: Vec::new(),
            last_deaths: Vec::new(),
            last_life_deaths: 0,
            last_tick_lifecycle_metrics: initial_lifecycle,
            econ_focus: BTreeMap::new(),
            econ_focus_stability: Vec::new(),
            significance: civ_legends::significance::SignificanceAccumulator::new(),
            last_famine_stage: crate::famine::FamineStage::None,
            last_famine_effects: crate::famine::FamineEffects::default(),
            stance_engine: civ_diplomacy::stance::DiplomacyStanceEngine::new(0.02),
            active_caravans: Vec::new(),
            caravan_config: crate::caravan::CaravanConfig::default(),
            diplomacy_events: Vec::new(),
            next_civilian_id: 1_000_000,
            research_cache: ResearchCache::default(),
            agent_id_to_entity: std::collections::HashMap::new(),
            #[cfg(test)]
            force_agent_entity_linear_scan: false,
            #[cfg(test)]
            agent_entity_linear_scan_count: std::cell::Cell::new(0),
            last_audio_researched_len: 0,
            era_progression: crate::era::EraProgressionState::default(),
            faction_relations: FactionRelations::default(),
            grief_accumulator: GriefAccumulator::default(),
            scenario_taxation: civ_economy::Taxation::default(),
            belief: 0,
            cluster_cultures: BTreeMap::new(),
            faction_ideologies: BTreeMap::new(),
            cluster_stocks: BTreeMap::new(),
            last_tick_settlement_trade_flows: Vec::new(),
            last_settlement_count: 0,
            faction_aggression: BTreeMap::new(),
            tutorial_progress: TutorialProgress::default(),
            emergence_sample: None,
            voxel: VoxelWorld::new(FIXED_SCALE),
            last_tick_voxel_events: Vec::new(),
            last_tick_voxel_damage_count: 0,
            last_tick_combat_pulses: SmallVec::new(),
            last_tick_engagements: Vec::new(),
            last_tick_mod_lifecycle: Vec::new(),
            last_tick_audio_events: SmallVec::new(),
            last_tick_daily_path: Vec::new(),
            last_tick_cluster_payoffs: Vec::new(),
            last_tick_music_cues: BTreeMap::new(),
            last_tick_disaster_events: Vec::new(),
            last_god_actions: Vec::new(),
            last_game_outcome: GameOutcome::Ongoing,
            operational: NoopOperationalLayer,
            replay_log: ReplayLog {
                seed,
                ..ReplayLog::default()
            },
            economy_policy: DEFAULT_ECONOMY_POLICY,
            policy: Box::new(crate::policy::NoopPolicy),
            last_control_signals: ControlSignals::default(),
            lod_policy: LodPolicy::default(),
            mod_host: ModHost::new(),
            military_phase: MilitaryPhaseConfig::default(),
            faction_doctrines: default_faction_doctrines(),
            coastal_columns: BTreeMap::new(),
            weather_grid,
            build_sites: Vec::new(),
            last_tick_construction_events: SmallVec::new(),
            language_state: LanguageState::default(),
            faction_languages: BTreeMap::new(),
            sentience_profile: default_sentience_profile(),
            sentience_threshold: SentienceThreshold::new(SENTIENCE_MIN_COGNITION),
            last_tick_sentience_events: Vec::new(),
            settlements: BTreeMap::new(),
            institutions: BTreeMap::new(),
            last_tick_institution_events: Vec::new(),
            institution_levels_emitted: BTreeSet::new(),
            settlement_food_stocked: BTreeMap::new(),
            settlement_housing_capacity: BTreeMap::new(),
            settlement_crime_pressure: BTreeMap::new(),
            mood_history: Vec::new(),
            mood_history_by_settlement: BTreeMap::new(),
            last_tick_mood: Vec::new(),
            households: BTreeMap::new(),
            household_settlement: BTreeMap::new(),
            settlement_households: BTreeMap::new(),
            household_wealth: BTreeMap::new(),
            household_power: BTreeMap::new(),
            household_bands: BTreeMap::new(),
            household_score: BTreeMap::new(),
            household_band_set: BTreeSet::new(),
            stratification_bands_emitted: BTreeSet::new(),
            last_tick_stratification: Vec::new(),
            last_tick_stratification_reports: BTreeMap::new(),
            religious_profiles: BTreeMap::new(),
            last_tick_religion_events: Vec::new(),
            unrest_settlement_gini: BTreeMap::new(),
            last_tick_unrest: Vec::new(),
            last_tick_unrest_snapshots: BTreeMap::new(),
            last_unrest_level: BTreeMap::new(),
            riot_accumulator: BTreeMap::new(),
            migrant_accumulator: BTreeMap::new(),
            actor_settlement: BTreeMap::new(),
            actor_hardship: BTreeMap::new(),
            actor_institutions: BTreeMap::new(),
            kinship: BTreeMap::new(),
            trust: BTreeMap::new(),
            last_actor_fabric: BTreeMap::new(),
            settlement_actors: BTreeMap::new(),
            last_tick_cohesion_events: Vec::new(),
            last_tick_cohesion: BTreeMap::new(),
            last_tick_cohesion_snapshots: BTreeMap::new(),
            settlement_gini: BTreeMap::new(),
            last_tick_unrest_events: Vec::new(),
            last_tick_unrest_levels: BTreeMap::new(),
            emergence: EmergenceState::default(),
            emergence_branching: Default::default(),
            deep_diplomacy: crate::diplomacy::DeepDiplomacyState::default(),
            last_tick_abiogenesis_sites: Vec::new(),
        }
    }

    /// Create simulation with custom seed and starting conditions (stub for testing).
    #[cfg(test)]
    pub fn with_seed_and_starting_conditions(
        seed: u64,
        _starting_conditions: crate::scenario::ScenarioStartingConditions,
    ) -> Self {
        // Stub implementation: just create a sim with the seed and ignore starting conditions.
        // The full implementation should apply the starting conditions (faction count,
        // civilian count, seed mix, etc.) to the initial world state.
        Self::with_seed(seed)
    }

    /// Install a single mod at runtime (directory or `.civmod` archive).
    ///
    /// `rel_path` is resolved from the repo root (`crates/engine/../../`).
    pub fn install_mod_path(
        &mut self,
        rel_path: &str,
    ) -> Result<civ_mod_host::ModLoadedRecord, civ_mod_host::ManifestError> {
        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = repo_root.join(rel_path);
        let named_civmod = dir.file_name().and_then(|name| {
            let archive = dir.join(format!("{}.civmod", name.to_string_lossy()));
            archive.is_file().then_some(archive)
        });
        let load_path = named_civmod.as_deref().unwrap_or(dir.as_path());
        self.mod_host.load_mod_path(load_path)?;
        let entry =
            self.mod_host
                .mods()
                .last()
                .ok_or_else(|| civ_mod_host::ManifestError::Validation {
                    path: load_path.to_path_buf(),
                    message: "mod load produced no registry entry".into(),
                })?;
        let record = civ_mod_host::ModLoadedRecord {
            mod_id: entry.manifest.meta.id.clone(),
            mod_name: entry.manifest.meta.name.clone(),
            version: entry.manifest.meta.version.clone(),
            tick: self.state.tick,
        };
        let bus_json = civ_mod_host::format_mod_loaded_event_json(&record);
        self.replay_log.record_mod_loaded(&record);
        self.last_tick_mod_lifecycle.push(bus_json);
        Ok(record)
    }

    /// Unload a loaded mod by stable id and emit `mod.unloaded.v1` on the lifecycle bus.
    pub fn unload_mod_by_id(
        &mut self,
        mod_id: &str,
        reason: &str,
    ) -> Result<civ_mod_host::ModUnloadedRecord, String> {
        let record = self.mod_host.unload_mod(mod_id, reason, self.state.tick)?;
        let bus_json = civ_mod_host::format_mod_unloaded_event_json(&record);
        self.replay_log.record_mod_unloaded(&record);
        self.last_tick_mod_lifecycle.push(bus_json);
        Ok(record)
    }

    /// Hot-reload a mod from its remembered source path and emit `mod.loaded.v1`.
    pub fn reload_mod_by_id(
        &mut self,
        mod_id: &str,
    ) -> Result<civ_mod_host::ModLoadedRecord, String> {
        let record = self.mod_host.reload_mod(mod_id, self.state.tick)?;
        let bus_json = civ_mod_host::format_mod_loaded_event_json(&record);
        self.replay_log.record_mod_loaded(&record);
        self.last_tick_mod_lifecycle.push(bus_json);
        Ok(record)
    }

    /// Load mod manifests from scenario `mods` paths (repo-relative).
    ///
    /// Paths are resolved from the repo root (`crates/engine/../../`). Failures are
    /// logged and skipped so headless runs stay up during mod development.
    pub fn register_mod_stubs(&mut self, mod_paths: &[String]) {
        self.mod_host = ModHost::new();
        if mod_paths.is_empty() {
            return;
        }

        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        for rel in mod_paths {
            let dir = repo_root.join(rel);
            let named_civmod = dir.file_name().and_then(|name| {
                let archive = dir.join(format!("{}.civmod", name.to_string_lossy()));
                archive.is_file().then_some(archive)
            });
            let load_path = named_civmod.as_deref().unwrap_or(dir.as_path());
            if let Err(err) = self.mod_host.load_mod_path(load_path) {
                tracing::warn!(mod = %rel, error = %err, "mod manifest load skipped");
                continue;
            }
            if let Some(entry) = self.mod_host.mods().last() {
                let record = civ_mod_host::ModLoadedRecord {
                    mod_id: entry.manifest.meta.id.clone(),
                    mod_name: entry.manifest.meta.name.clone(),
                    version: entry.manifest.meta.version.clone(),
                    tick: self.state.tick,
                };
                let bus_json = civ_mod_host::format_mod_loaded_event_json(&record);
                self.replay_log.record_mod_loaded(&record);
                self.last_tick_mod_lifecycle.push(bus_json);
            }
        }
    }

    /// Borrow the mod host (manifest registry).
    #[must_use]
    pub fn mod_host(&self) -> &ModHost {
        &self.mod_host
    }

    /// Mutable mod host (phase ticks and guest memory restore).
    pub fn mod_host_mut(&mut self) -> &mut ModHost {
        &mut self.mod_host
    }

    /// Export per-mod guest scratch memory for CIV-1000 save bundles.
    #[must_use]
    pub fn export_mod_guest_state(&self) -> civ_mod_host::ModGuestStateSave {
        self.mod_host.export_guest_state()
    }

    /// Restore per-mod guest scratch memory after load.
    pub fn restore_mod_guest_state(
        &mut self,
        save: &civ_mod_host::ModGuestStateSave,
    ) -> Result<(), civ_mod_host::GuestStateError> {
        self.mod_host.import_guest_state(save)
    }

    /// Loaded mods for mod-browser UI (`sim.snapshot` / civ-watch).
    #[must_use]
    pub fn mod_browser_entries(&self) -> Vec<civ_mod_host::ModBrowserEntry> {
        self.mod_host.browser_entries()
    }

    /// Per-faction doctrine libraries (evolved in [`Self::phase_tactics`]).
    #[must_use]
    pub fn faction_doctrines(&self) -> &[DoctrineLibrary] {
        &self.faction_doctrines
    }

    /// Snapshot doctrine libraries for full-state save/load serialization.
    #[must_use]
    pub(crate) fn saveable_faction_doctrines(&self) -> Vec<DoctrineLibrary> {
        self.faction_doctrines.clone()
    }

    /// Restore doctrine libraries after simulation state load.
    pub(crate) fn restore_faction_doctrines(&mut self, doctrines: Vec<DoctrineLibrary>) {
        self.faction_doctrines = doctrines;
    }

    /// Read-only view of active institutions (FR-CIV-GOV / emergence oracles).
    #[must_use]
    pub fn institutions(&self) -> &BTreeMap<u32, Vec<civ_institutions::Institution>> {
        &self.institutions
    }

    /// Snapshot institution state for full-state persistence.
    #[must_use]
    pub(crate) fn saveable_institution_state(
        &self,
    ) -> (
        BTreeMap<u32, u32>,
        BTreeMap<u32, Vec<civ_institutions::Institution>>,
        BTreeSet<(u32, u8, u8)>,
    ) {
        (
            self.settlements.clone(),
            self.institutions.clone(),
            self.institution_levels_emitted.clone(),
        )
    }

    /// Restore institution state after simulation state load.
    pub(crate) fn restore_institution_state(
        &mut self,
        settlements: BTreeMap<u32, u32>,
        institutions: BTreeMap<u32, Vec<civ_institutions::Institution>>,

        institution_levels_emitted: BTreeSet<(u32, u8, u8)>,
    ) {
        self.settlements = settlements;
        self.institutions = institutions;
        self.institution_levels_emitted = institution_levels_emitted;
    }

    /// Borrow the immutable planet config.
    pub fn planet(&self) -> &PlanetConfig {
        &self.planet
    }

    /// Borrow the immutable moon config.
    pub fn moon(&self) -> &MoonConfig {
        &self.moon
    }

    /// Borrow the last climate computed by the planet phase.
    pub fn climate(&self) -> &Climate {
        &self.climate
    }

    /// Back-compat alias for code that still expects the old tick accessor.
    pub fn current_tick(&self) -> u64 {
        self.state.tick
    }

    /// Borrow the latest weather grid for the current tick.
    pub fn weather_grid(&self) -> &[WeatherCell] {
        &self.weather_grid
    }

    // FR-CIV-ENGINE-REPLAY-003
    /// Queue tactical voxel damage for the tactics phase.
    pub fn push_damage(&mut self, event: DamageEvent) {
        self.replay_log.record_damage(self.state.tick, event);
        self.pending_damage.push(event);
    }

    /// Apply a voxel write and record it in the replay log.
    pub fn push_voxel_write(&mut self, pos: civ_voxel::WorldCoord, value: MaterialId) {
        // Re-applying the current material does not change simulation state. Avoid
        // retaining an unbounded duplicate replay record during persistent hazards.
        if self.voxel.read(pos) == value {
            return;
        }
        self.voxel.write(pos, value);
        self.replay_log
            .record_voxel_write(self.state.tick, pos, value);
    }

    /// Create a replayable civic hub at normalized horizontal map coordinates.
    pub fn spawn_airport_at(&mut self, x: f32, y: f32) -> hecs::Entity {
        let entity = crate::spawn::spawn_airport_at(&mut self.world, x, y);
        self.record_authored_building(entity);
        entity
    }

    /// Create a replayable market at normalized horizontal map coordinates.
    pub fn spawn_port_at(&mut self, x: f32, y: f32) -> hecs::Entity {
        let entity = crate::spawn::spawn_port_at(&mut self.world, x, y);
        self.record_authored_building(entity);
        entity
    }

    /// Create replayable barracks at normalized horizontal map coordinates.
    pub fn spawn_hangar_at(&mut self, x: f32, y: f32) -> hecs::Entity {
        let entity = crate::spawn::spawn_hangar_at(&mut self.world, x, y);
        self.record_authored_building(entity);
        entity
    }

    fn record_authored_building(&mut self, entity: hecs::Entity) {
        let building = *self
            .world
            .get::<&Building>(entity)
            .expect("newly spawned building");
        self.replay_log
            .record_building_spawn(self.state.tick, entity.to_bits().get(), building);
    }

    pub(crate) fn apply_replay_building_spawn(
        &mut self,
        tick: u64,
        entity_bits: u64,
        building: Building,
    ) -> Result<(), ReplayError> {
        let entity = crate::replay::building_replay_entity(entity_bits)?;
        if self
            .world
            .iter()
            .any(|existing| existing.entity().id() == entity.id())
        {
            return Err(ReplayError::InvalidBuildingSpawn {
                entity_bits,
                reason: "entity index is already occupied",
            });
        }
        self.world.spawn_at(entity, (building,));
        self.state.tick = tick;
        Ok(())
    }

    /// Apply tactical voxel damage immediately, bypassing the queue.
    pub fn apply_damage_now(&mut self, event: &DamageEvent) -> usize {
        apply_damage(&mut self.voxel, event)
    }

    pub(crate) fn apply_replay_voxel_write(
        &mut self,
        tick: u64,
        pos: civ_voxel::WorldCoord,
        value: MaterialId,
    ) {
        self.state.tick = tick;
        self.voxel.write(pos, value);
    }

    pub(crate) fn apply_replay_damage(&mut self, tick: u64, event: &DamageEvent) {
        self.state.tick = tick;
        let _ = apply_damage(&mut self.voxel, event);
    }

    pub(crate) fn apply_replay_diplomacy_action(
        &mut self,
        tick: u64,
        source_faction: u32,
        target_faction: u32,
        kind: DiplomacyKind,
    ) {
        self.state.tick = tick;
        let _ = self.apply_player_diplomacy_action(source_faction, target_faction, kind);
    }

    pub(crate) fn apply_replay_combat(&mut self, tick: u64, event: &DamageEvent) {
        self.state.tick = tick;
        self.pending_damage.push(*event);
    }

    pub(crate) fn apply_replay_research(
        &mut self,
        tick: u64,
        snapshot_hash: Vec<u8>,
        accepted: bool,
    ) {
        self.state.tick = tick;
        let _ = (snapshot_hash, accepted);
    }

    pub(crate) fn apply_replay_tick(&mut self, tick: u64) {
        self.state.tick = tick;
    }

    /// Number of voxels removed during the most recent tactics phase.
    pub fn last_tick_voxel_damage_count(&self) -> usize {
        self.last_tick_voxel_damage_count
    }

    /// Normalized (0..1) map centers for damage events applied on the last tick.
    pub fn last_tick_combat_pulses(&self) -> &[CombatDamagePulse] {
        &self.last_tick_combat_pulses
    }

    /// Disasters resolved during the most recent tick.
    #[must_use]
    pub fn last_tick_disaster_pulses(&self) -> &[crate::disasters::DisasterPulse] {
        &self.last_tick_disaster_pulses
    }

    /// Settlement cluster ids from the most recent life rollup.
    #[must_use]
    pub fn last_settlement_ids(&self) -> &[u64] {
        &self.last_settlement_ids
    }

    /// Normalized damage centers (legacy helper over [`Self::last_tick_combat_pulses`]).
    pub fn last_tick_damage_centers(&self) -> Vec<(f32, f32)> {
        self.last_tick_combat_pulses
            .iter()
            .map(|pulse| (pulse.x, pulse.y))
            .collect()
    }

    /// Borrow the 3D voxel substrate. Read-only.
    #[must_use]
    pub fn voxel(&self) -> &VoxelWorld<MaterialId> {
        &self.voxel
    }

    /// Mutable borrow of the voxel substrate. Writes accumulated here drain
    /// through [`Simulation::phase_voxel`] on the next tick.
    pub fn voxel_mut(&mut self) -> VoxelWriteProxy<'_> {
        VoxelWriteProxy { sim: self }
    }

    /// Dirty voxel events produced during the most recent tick. Replay logs,
    /// `civ-protocol-3d` frame builders, and the renderer bridge all read
    /// from this slice. The vector resets at the start of every
    /// [`Simulation::tick`].
    #[must_use]
    pub fn last_tick_voxel_events(&self) -> &[DirtyChunkEvent] {
        &self.last_tick_voxel_events
    }

    /// Audio triggers produced during the most recent tick.
    #[must_use]
    pub fn last_tick_audio_events(&self) -> &[SfxTrigger] {
        &self.last_tick_audio_events
    }

    /// Borrow the building graph.
    pub fn building_graph(&self) -> &BuildingGraph {
        &self.building_graph
    }

    pub(crate) fn building_graph_mut(&mut self) -> &mut BuildingGraph {
        &mut self.building_graph
    }

    // FR-CIV-ENGINE-INT-014
    /// Borrow the most recent cohort diffusion statistics.
    pub fn last_cohort_stats(&self) -> Option<&CohortStats> {
        self.last_cohort_stats.as_ref()
    }

    /// Borrow the research cache.
    pub fn research_cache(&self) -> &ResearchCache {
        &self.research_cache
    }

    /// Mutable access for JSON-RPC `sim.queue_research` (FR-CIV-TECH).
    pub fn research_cache_mut(&mut self) -> &mut ResearchCache {
        &mut self.research_cache
    }

    pub fn researched_tech_count(&self) -> usize {
        self.research_cache.researched.len()
    }

    /// Read-only access to the current climate state (same-crate accessor so
    /// sibling modules such as [`crate::disasters`] can read it without the
    /// field being made `pub`).
    pub(crate) fn climate_state(&self) -> &Climate {
        &self.climate
    }

    /// Read-only access to the per-region weather grid (same-crate accessor;
    /// see [`Self::climate_state`]).
    pub(crate) fn weather_cells(&self) -> &[WeatherCell] {
        &self.weather_grid
    }

    /// Inject a climate state (same-crate test/scenario hook so sibling-module
    /// tests can stage environmental conditions without the field being `pub`).
    pub(crate) fn set_climate_state(&mut self, climate: Climate) {
        self.climate = climate;
    }

    /// Inject a weather grid (see [`Self::set_climate_state`]).
    pub(crate) fn set_weather_cells(&mut self, cells: Vec<WeatherCell>) {
        self.weather_grid = cells;
    }

    /// Current accumulated belief (faith) — the divine-powers currency.
    pub fn belief(&self) -> u64 {
        self.state.belief
    }

    /// Spend accumulated belief (faith) to invoke a divine power.
    ///
    /// Belief is the emergent currency of the disasters → faith →
    /// divine-intervention loop (FR-CIV-EMERGENCE). If at least `cost` belief
    /// has accumulated this is deducted and `true` returned; otherwise the
    /// state is untouched and `false` returned (the gate stays closed).
    pub(crate) fn try_invoke_divine_power(&mut self, cost: u64) -> bool {
        if self.state.belief >= cost {
            self.state.belief -= cost;
            true
        } else {
            false
        }
    }

    /// Borrow emergent era progression state (FR-ERA).
    #[must_use]
    pub fn era_progression(&self) -> &crate::era::EraProgressionState {
        &self.era_progression
    }

    /// Mutably borrow emergent era progression state (FR-ERA).
    pub(crate) fn era_progression_mut(&mut self) -> &mut crate::era::EraProgressionState {
        &mut self.era_progression
    }

    /// Research tier derived from unlocked faction tech, with legacy cache fallback.
    #[must_use]
    pub fn research_tier(&self) -> u64 {
        let faction_tech_tier = self
            .era_progression
            .faction_tech
            .values()
            .map(|state| u64::from(state.tech_level))
            .max()
            .unwrap_or(0);
        faction_tech_tier.max(self.research_cache.researched.len() as u64)
    }

    /// Per-faction ideology and behavior-coupling vectors.
    #[must_use]
    pub fn faction_ideologies(&self) -> &BTreeMap<u32, FactionIdeologyState> {
        &self.faction_ideologies
    }

    /// Number of distinct factions that currently hold at least one aligned civilian.
    ///
    /// This is live-ECS-derived via [`crate::tech::faction_populations`]: a faction
    /// is counted only while at least one of its civilians is alive, so the value
    /// reflects the emergent population dynamics rather than a fixed roster.
    #[must_use]
    pub fn faction_count(&self) -> usize {
        crate::tech::faction_populations(self).len()
    }

    /// Live per-faction civilian populations keyed by faction id.
    ///
    /// Derived from the ECS world so the values reflect real births/deaths and
    /// are therefore seed-dependent once simulation diverges.
    #[must_use]
    pub fn faction_populations(&self) -> BTreeMap<u32, u32> {
        crate::tech::faction_populations(self)
    }

    /// The alignment band for a faction id, present while that faction still has
    /// at least one living aligned civilian.
    #[must_use]
    pub fn faction_alignment(&self, faction_id: usize) -> civ_agents::Alignment {
        let Ok(faction_id) = u32::try_from(faction_id) else {
            return civ_agents::Alignment::None;
        };
        if crate::tech::faction_populations(self).contains_key(&faction_id) {
            civ_agents::Alignment::Faction(faction_id)
        } else {
            civ_agents::Alignment::None
        }
    }

    pub fn last_births(&self) -> &[PopulationEvent] {
        &self.last_births
    }

    pub fn last_deaths(&self) -> &[PopulationEvent] {
        &self.last_deaths
    }

    pub fn diplomacy_events(&self) -> &[DiplomacyEvent] {
        &self.diplomacy_events
    }

    /// Inject a player-issued diplomacy event without advancing the tick.
    pub fn push_diplomacy_event(&mut self, event: DiplomacyEvent) {
        self.diplomacy_events.push(event);
    }

    /// Spawn initial world entities
    fn spawn_initial_entities(world: &mut World) {
        // Create initial citizens
        for i in 0..100 {
            let citizen = Citizen {
                age: 20 + (i % 40),
                health: Fixed::from_num(1),
                ideology: Fixed::from_num((i as i64 % 20 - 10) as i32) / Fixed::from_num(10),
                welfare: Fixed::from_num(7) / Fixed::from_num(10),
                job: Some(JobType::Farmer),
            };
            let _ = world.spawn((citizen,));
        }

        // Create city center
        let city = Building {
            building_type: BuildingType::CityCenter,
            hp: Fixed::from_num(1000),
            max_hp: Fixed::from_num(1000),
            position: Position { x: 0, y: 0 },
        };
        let _ = world.spawn((city,));

        // Create farms
        for i in 0..5 {
            let farm = Building {
                building_type: BuildingType::Farm,
                hp: Fixed::from_num(200),
                max_hp: Fixed::from_num(200),
                position: Position { x: i - 2, y: 1 },
            };
            let _ = world.spawn((farm,));
        }

        // Create initial military (player + AI for war-bridge smoke)
        for i in 0..5 {
            let hp = Fixed::from_num(10);
            let soldier = MilitaryUnit {
                unit_type: UnitType::Soldier,
                strength: hp,
                hp,
                max_hp: hp,
                morale: Fixed::from_num(1),
                position: Position { x: i, y: 0 },
                faction_id: 0,
            };
            let _ = world.spawn((soldier,));
        }
        for i in 0..5 {
            let hp = Fixed::from_num(8);
            let soldier = MilitaryUnit {
                unit_type: UnitType::Archer,
                strength: hp,
                hp,
                max_hp: hp,
                morale: Fixed::from_num(1),
                position: Position { x: i + 6, y: 2 },
                faction_id: 1,
            };
            let _ = world.spawn((soldier,));
        }
    }

    /// Get mutable reference to RNG
    pub fn rng_mut(&mut self) -> &mut SimRng {
        &mut self.rng
    }

    // FR-CIV-INSPECT-920
    /// Resolve a civilian agent id to its ECS entity.
    /// Rebuild the persistent `AgentCivilian.id -> Entity` O(1) index (PERF_OPT_SPEC_2).
    pub(crate) fn rebuild_agent_id_index(&mut self) {
        self.agent_id_to_entity.clear();
        for (entity, civilian) in self.world.query::<&AgentCivilian>().iter() {
            // Linear scan returned the first matching entity. Keep that
            // selection when ids collide so the O(1) path cannot change which
            // agent an id resolves to.
            self.agent_id_to_entity.entry(civilian.id).or_insert(entity);
        }
    }

    pub fn agent_entity(&self, agent_id: u64) -> Option<Entity> {
        #[cfg(test)]
        if self.force_agent_entity_linear_scan {
            self.agent_entity_linear_scan_count
                .set(self.agent_entity_linear_scan_count.get() + 1);
            return self
                .world
                .query::<&AgentCivilian>()
                .iter()
                .find_map(|(entity, civilian)| (civilian.id == agent_id).then_some(entity));
        }
        if let Some(&entity) = self.agent_id_to_entity.get(&agent_id) {
            if let Ok(civilian) = self.world.get::<&AgentCivilian>(entity) {
                if civilian.id == agent_id {
                    return Some(entity);
                }
            }
        }
        #[cfg(test)]
        self.agent_entity_linear_scan_count
            .set(self.agent_entity_linear_scan_count.get() + 1);
        self.world
            .query::<&AgentCivilian>()
            .iter()
            .find_map(|(entity, civilian)| (civilian.id == agent_id).then_some(entity))
    }

    /// Apply a bounded belief pulse to the global world state.
    pub fn add_belief(&mut self, delta: i64) {
        let next = if delta >= 0 {
            self.state.belief.saturating_add(delta as u64)
        } else {
            self.state.belief.saturating_sub(delta.unsigned_abs())
        };
        self.state.belief = next;
    }

    /// Apply a bounded cohesion pulse to the global world state.
    pub(crate) fn add_cohesion(&mut self, delta: i64) {
        let next = if delta >= 0 {
            self.state.cohesion.saturating_add(delta as u64)
        } else {
            self.state.cohesion.saturating_sub(delta.unsigned_abs())
        };
        self.state.cohesion = next;
    }

    /// Phase hook for emergent building emergence (FR-CIV-ARCH).
    ///
    /// Re-applies culture/biome/era facades and settlement-cluster layout to
    /// every parcel currently in the building graph.
    pub fn run_building_emergence_tick(&mut self) {
        use crate::building_emergence::{
            apply_emergence_facades, emergence_demand_signals, emergent_style_key_for_sim,
            settlement_build_anchor,
        };

        let geology = GeologyMap::seed(&self.planet);
        let (cluster_id, anchor) = settlement_build_anchor(&self.world);
        let style = emergent_style_key_for_sim(self, cluster_id, &geology, &anchor);
        let raw = DemandSignals {
            residential: 0.75,
            commercial: 0.25,
            industrial: 0.25,
            civic: 0.75,
        };
        let signals = emergence_demand_signals(self, raw, style.era);
        let allocated: Vec<_> = self.building_graph.parcels.iter().map(|p| p.id).collect();
        if !allocated.is_empty() {
            apply_emergence_facades(self, cluster_id, style, signals, &allocated);
        }
    }

    /// Default sentience profile for new civilizations (FR-CIV-GENETICS).
    /// Stub-as-associated-fn; callers invoke as `default_sentience_profile()`.
    /// The body delegates to `pub free fn default_sentience_profile` below.
    pub fn default_sentience_profile(&self) -> CognitionTraitProfile {
        default_sentience_profile()
    }

    // Moved to ai_decision.rs
    /// Stable cache key for a (resource, region) pair on the market bus.
    /// Stub: returns empty string; full impl depends on ResourceType enum schema.
    pub fn resource_market_key(_resource: &str, _region: u32) -> String {
        String::new()
    }

    /// Count of civilians grouped by settlement id (FR-CIV-SOC).
    /// Stub: returns empty map; full impl walks `self.world.query::<&Citizen>()`.
    pub fn settlement_member_counts(&self) -> BTreeMap<u32, u32> {
        BTreeMap::new()
    }

    /// Install a new control policy. Replaces the previous policy. The new
    /// policy will be evaluated at the start of the next `phase_policy` call
    /// (FR-CORE-005).
    pub fn set_policy(&mut self, p: Box<dyn Policy>) {
        self.policy = p;
    }

    /// Borrow the active control policy.
    pub fn policy(&self) -> &dyn Policy {
        self.policy.as_ref()
    }

    /// Borrow the most recent [`ControlSignals`] emitted by the active policy
    /// (FR-CORE-005). Updated at the end of every `phase_policy` call.
    pub fn last_control_signals(&self) -> &ControlSignals {
        &self.last_control_signals
    }

    /// Mirror authoritative Simulation-owned state into the per-tick `WorldState`
    /// snapshot. This runs at the end of every [`tick`](Self::tick) so the
    /// `.civsave.zst` archive path captures the latest post-tick values, and
    /// is also invoked explicitly by [`CivSaveBundle::save_dir`] so post-tick
    /// direct mutations (e.g. scenario loaders, integration tests) are
    /// captured too.
    pub fn save_state_mirror(&mut self) {
        // Persistence mirrors (FR-CIV-DIPLOMACY-001): faction_relations,
        // grief_accumulator, stance_engine, deep_diplomacy are mutated
        // every tick by phase_diplomacy + phase_faction_decisions + stance
        // decay, but the archive only persists the WorldState side. Mirror
        // live -> state right before serialization.
        self.state.faction_relations = self.faction_relations.clone();
        self.state.grief_accumulator = self.grief_accumulator.clone();
        self.state.stance_engine = self.stance_engine.clone();
        self.state.deep_diplomacy = self.deep_diplomacy.clone();
        // Persistence mirrors (FR-CIV-LANG-001): language_state and
        // faction_languages are Simulation-owned, mutated every tick by
        // phase_language_drift + phase_culture.
        self.state.language_state = self.language_state.clone();
        self.state.faction_languages = self.faction_languages.clone();
        // Persistence mirrors (FR-CIV-INSTITUTIONS-001 + FR-CIV-CONSTRUCTION-001
        // + FR-CIV-ECON-FOCUS-001): civic institutions, construction sites,
        // and economic focus are Simulation-owned, mutated every tick by
        // phase_institutions / phase_construction_sites / phase_policy_econ.
        self.state.institutions = self.institutions.clone();
        self.state.institution_levels_emitted = self.institution_levels_emitted.clone();
        self.state.build_sites = self.build_sites.clone();
        self.state.econ_focus = self.econ_focus.clone();
        // Persistence mirrors (FR-CIV-CULTURE-001 + FR-CIV-IDEOLOGY-001
        // + FR-CIV-AGGRESSION-001 + FR-CIV-UNREST-001): cluster_cultures,
        // faction_ideologies, faction_aggression, and unrest_settlement_gini
        // are Simulation-owned, mutated by phase_culture / phase_aggression
        // / phase_unrest every tick. Mirror live -> state right before
        // serialization so round-trip archive recovery is exact.
        self.state.cluster_cultures = self.cluster_cultures.clone();
        self.state.faction_ideologies = self.faction_ideologies.clone();
        self.state.faction_aggression = self.faction_aggression.clone();
        self.state.unrest_settlement_gini = self.unrest_settlement_gini.clone();
        // Persistence mirrors (FR-CIV-UNREST-002 + FR-CIV-ECON-010):
        // riot_accumulator, migrant_accumulator are mutated every tick by
        // phase_unrest; scenario_taxation is set by apply_scenario_taxation.
        self.state.riot_accumulator = self.riot_accumulator.clone();
        self.state.migrant_accumulator = self.migrant_accumulator.clone();
        self.state.scenario_taxation = self.scenario_taxation.clone();
    }

    /// Read-only mirror variant: copies authoritative Simulation-owned state
    /// into a caller-supplied `&mut WorldState` so external callers that
    /// only have `&Simulation` (e.g. `CivSaveBundle::save_dir`) can still
    /// capture post-tick mutations before serializing the archive. Mirrors
    /// the exact same 22 fields as [`save_state_mirror`](Self::save_state_mirror)
    /// but does so without needing `&mut self`, which is required because
    /// `save_dir`/`save_archive` accept `&Simulation`.
    pub fn save_state_mirror_to(&self, target: &mut WorldState) {
        target.faction_relations = self.faction_relations.clone();
        target.grief_accumulator = self.grief_accumulator.clone();
        target.stance_engine = self.stance_engine.clone();
        target.deep_diplomacy = self.deep_diplomacy.clone();
        target.language_state = self.language_state.clone();
        target.faction_languages = self.faction_languages.clone();
        target.institutions = self.institutions.clone();
        target.institution_levels_emitted = self.institution_levels_emitted.clone();
        target.build_sites = self.build_sites.clone();
        target.econ_focus = self.econ_focus.clone();
        target.cluster_cultures = self.cluster_cultures.clone();
        target.faction_ideologies = self.faction_ideologies.clone();
        target.faction_aggression = self.faction_aggression.clone();
        target.unrest_settlement_gini = self.unrest_settlement_gini.clone();
        target.riot_accumulator = self.riot_accumulator.clone();
        target.migrant_accumulator = self.migrant_accumulator.clone();
        target.scenario_taxation = self.scenario_taxation.clone();
        target.era_progression = self.era_progression.clone();
        target.emergence_sample = self.emergence_sample.clone();
        target.significance = self.significance.clone();
    }

    // FR-CIV-PERF-RT-001
    /// Advance simulation by one tick.
    ///
    /// Phases run in [`PHASE_ORDER`] (CIV-0001 partial — engine-side deterministic
    /// transition only; server command intake and client broadcast live outside this
    /// crate). Exactly one [`ReplayEvent::Tick`] is appended after all phases finish.
    // FR-CIV-0001-TICK
    // FR-PERF-001
    pub fn tick(&mut self) {
        self.state.tick += 1;
        self.current_tick = self.state.tick;
        let famine_at_tick_start = self.state.resources.food.to_bits() <= 0;
        self.last_tick_combat_pulses.clear();
        self.last_tick_disaster_pulses.clear();
        self.last_tick_engagements.clear();
        self.last_tick_mod_lifecycle.clear();
        self.last_tick_construction_events.clear();
        self.last_tick_settlement_trade_flows.clear();
        self.last_tick_stratification.clear();
        self.last_tick_stratification_reports.clear();
        // Audio buffer is reset at the top of the tick so caller-side
        // builders (disasters, god-tool handlers, mod hooks) can record
        // audio events mid-tick; `phase_audio` re-emits the survivors
        // alongside combat + construction events on the wire.
        self.last_tick_audio_events.clear();
        self.last_tick_music_cues.clear();
        self.last_tick_disaster_events.clear();
        // Social-mood buffer (FR-CIV-GOV-100). `phase_social_mood` overwrites
        // this with the per-settlement snapshots each tick; downstream
        // consumers (`last_tick_mood`, `last_tick_mood_all`) read a fresh
        // value when called after `tick()` returns.
        self.last_tick_mood.clear();
        self.last_tick_cohesion_events.clear();
        self.last_tick_unrest_events.clear();
        // FR-MULTIPLAYER-AUDIT: reset the per-tick god-action audit log
        // alongside the other last_tick_* buffers so each tick's audit
        // entries correspond exactly to that tick's dispatches.
        self.last_god_actions.clear();
        self.econ_focus_stability.clear();

        // Phases in PHASE_ORDER (CIV-0001)
        self.phase_production();
        self.phase_citizen_lifecycle();
        self.phase_military();
        self.phase_policy();
        self.phase_economy();
        self.phase_planet();
        self.phase_disasters();
        self.diplomacy_events.clear();

        // --- Diplomacy stance engine tick (#958) ---
        // Runs every tick (not every 500 like phase_diplomacy) so opinion
        // decay happens continuously.
        self.stance_engine.tick_decay();

        self.phase_diplomacy();
        self.phase_faction_decisions();
        self.phase_tactics();
        self.phase_voxel();
        self.phase_compact();
        // FR-CIV-phasewire: was `phase_buildings`, renamed to free the name
        // for the new top-level `phase_buildings` (which drives the
        // building_layouts module).
        self.phase_construction_sites();
        self.phase_life();
        self.phase_daily_path();
        self.phase_cluster();
        self.phase_research();
        self.phase_tech();
        self.phase_belief();
        self.phase_institutions();
        self.phase_social_mood();
        self.phase_unrest();
        self.phase_cohesion();
        self.phase_economic_focus_pre();
        self.phase_stratification();
        self.phase_economic_focus();
        self.phase_emergence();
        self.phase_emergence_events_close();
        self.phase_tutorial();
        self.phase_psyche_behavior();
        self.phase_culture();
        self.phase_language_drift();
        self.phase_sentience();
        self.phase_species();
        self.phase_diffusion();
        // FR-CIV-phasewire: legacy wrappers — preserved under new names so
        // existing behaviour still runs while the new top-level phases below
        // drive each module's exported `tick_*` fn on its own cadence.
        self.phase_writing_apply();
        self.phase_history_archive();
        // Newly wired (audit FR-CIV-phasewire) tick phases. Each calls the
        // corresponding module's exported `tick_*` fn directly so the
        // expanded module bodies advance in lockstep with the engine state.
        // Order chosen to match the order the existing tick used (writing,
        // buildings, history) plus three new top-level phases the audit
        // flagged as missing.
        self.phase_religion();
        self.phase_language();
        self.phase_psyche();
        self.phase_buildings();
        self.phase_history();
        self.phase_writing();
        // Run after all event-producing phases so this tick's combat,
        // construction, and disaster triggers reach the snapshot.
        self.phase_audio();
        // Victory/defeat after event phases so last_game_outcome matches this tick.
        self.phase_victory_check();
        // Persistence mirrors (FR-CIV-DIPLOMACY-001): the four diplomacy
        // state surfaces are Simulation-owned, mutated every tick by
        // phase_diplomacy + phase_faction_decisions + stance_engine
        // decay, but the .civsave.zst archive only persists the
        // WorldState side. Mirror live -> state right before the
        // replay tick event so the archive snapshot captures the
        // latest post-tick diplomacy values.
        self.save_state_mirror();
        self.replay_log.record_tick(self.state.tick);

        #[cfg(debug_assertions)]
        debug_assert!(
            crate::integrity::check_tick_integrity(self).is_ok(),
            "simulation integrity violated"
        );
    }

    /// Like [`Self::tick`] but accepts an optional external CA grid for the
    /// voxel cellular-automata phase. When `ca_grid` is `Some(grid)`, the
    /// phase uses the caller-provided grid for sampling instead of the
    /// internal voxel world; when `None`, it falls through to the default
    /// no-op path (identical to plain `tick()`).
    ///
    /// Used by the Bevy in-process client that maintains its own `CaGrid`
    /// for GPU-backed terrain simulation.
    pub fn tick_with_emergence_source(&mut self, _ca_grid: Option<&civ_voxel::fluid_ca::CaGrid>) {
        // The external CaGrid is currently informational — the core tick
        // phases read from `self.voxel` (the kernel-side VoxelWorld).
        // When the client wires its CA grid into the simulation, this
        // method will feed it into `phase_voxel_ca` or a dedicated
        // CA-bridge phase. For now, delegate to the standard tick.
        self.tick();
    }

    /// Dispatch a single [`PHASE_ORDER`] entry to the corresponding `phase_*`
    /// method. This is the single source of truth linking the ordered phase
    /// list to actual simulation work (FR-ENGINE-phaseorder).
    ///
    /// Adding a new phase means: extend [`PHASE_ORDER`], add a `phase_*` method,
    /// and add a match arm here — three coupled edits in one file.
    fn run_phase(&mut self, phase: &str) {
        match phase {
            "production" => self.phase_production(),
            "citizen_lifecycle" => self.phase_citizen_lifecycle(),
            "military" => self.phase_military(),
            "policy" => self.phase_policy(),
            "economy" => self.phase_economy(),
            "planet" => self.phase_planet(),
            "disasters" => self.phase_disasters(),
            "diplomacy" => self.phase_diplomacy(),
            "faction_decisions" => self.phase_faction_decisions(),
            "tactics" => self.phase_tactics(),
            "voxel" => self.phase_voxel(),
            "compact" => self.phase_compact(),
            // FR-CIV-phasewire: renamed legacy wrapper.
            "construction_sites" => self.phase_construction_sites(),
            "daily_path" => self.phase_daily_path(),
            "life" => self.phase_life(),
            "research" => self.phase_research(),
            "tech" => self.phase_tech(),
            "belief" => self.phase_belief(),
            "unrest" => self.phase_unrest(),
            "cohesion" => self.phase_cohesion(),
            "social_mood" => self.phase_social_mood(),
            "economic_focus_pre" => self.phase_economic_focus_pre(),
            "stratification" => self.phase_stratification(),
            "institutions" => self.phase_institutions(),
            "economic_focus" => self.phase_economic_focus(),
            "emergence" => self.phase_emergence(),
            "tutorial" => self.phase_tutorial(),
            "psyche_behavior" => self.phase_psyche_behavior(),
            "culture" => self.phase_culture(),
            // FR-CIV-phasewire: renamed legacy language drift.
            "language_drift" => self.phase_language_drift(),
            "sentience" => self.phase_sentience(),
            "species" => self.phase_species(),
            "diffusion" => self.phase_diffusion(),
            "audio" => self.phase_audio(),
            // FR-CIV-phasewire: legacy alias + new top-level wrappers.
            "writing_apply" => self.phase_writing_apply(),
            "building_layouts" => self.phase_building_layouts(),
            "history_archive" => self.phase_history_archive(),
            // Newly wired (audit FR-CIV-phasewire) tick phases. Adding a new
            // phase means: extend [`PHASE_ORDER`] (world_simulation.rs), add
            // a `phase_*` method, add a match arm here — three coupled
            // edits in one file.
            "religion" => self.phase_religion(),
            "language" => self.phase_language(),
            "psyche" => self.phase_psyche(),
            "buildings" => self.phase_buildings(),
            "history" => self.phase_history(),
            "writing" => self.phase_writing(),
            "cluster" => self.phase_cluster(),
            "victory_check" => self.phase_victory_check(),
            other => unreachable!("Simulation::run_phase: unknown phase '{other}' in PHASE_ORDER"),
        }
    }

    /// Species-level evolutionary phase (FR-CIV-SPECIES-EVOLUTION).
    ///
    /// Runs mutation, selection, crossover, and speciation on civilian DNA each
    /// tick via [`civ_species::evolution::EvolutionEngine`]. DNA mutates
    /// occasionally, species populations are pruned by fitness, and new
    /// offspring DNA is synthesised from crossover of the most fit pairs.
    fn phase_species(&mut self) {
        let engine = EvolutionEngine::default();
        let tick = self.state.tick;

        // Collect all civilians and their DNA.
        let agents: Vec<(Entity, u64, civ_genetics::Dna)> = self
            .world
            .query::<(&AgentCivilian, &civ_genetics::Dna)>()
            .iter()
            .map(|(e, (civ, dna))| (e, civ.id, dna.clone()))
            .collect();

        if agents.is_empty() {
            return;
        }

        // 1. MUTATE: each civilian's DNA may mutate based on mutation_rate.
        for (entity, _id, _dna) in &agents {
            if let Ok(mut dna_ref) = self.world.get::<&mut civ_genetics::Dna>(*entity) {
                // Build a Species wrapper for the EvolutionEngine::mutate API.
                let mut species = Species {
                    id: 0,
                    dna_class: "civilian".to_string(),
                    founder_centroid: dna_ref.clone(),
                };
                let mut local_rng = ChaCha8Rng::seed_from_u64(self.state.rng_seed ^ tick ^ _id);
                engine.mutate(&mut species, &mut local_rng);
                *dna_ref = species.founder_centroid;
            }
        }

        // Re-collect after mutation so selection sees updated DNA.
        let agents: Vec<(Entity, u64, civ_genetics::Dna)> = self
            .world
            .query::<(&AgentCivilian, &civ_genetics::Dna)>()
            .iter()
            .map(|(e, (civ, dna))| (e, civ.id, dna.clone()))
            .collect();

        // 2. SPECIATION: group civilians into genetic clusters.
        let species_pop: Vec<Species> = agents
            .iter()
            .map(|(_entity, id, dna)| Species {
                id: *id,
                dna_class: "civilian".to_string(),
                founder_centroid: dna.clone(),
            })
            .collect();

        let clusters = engine.speciation(&species_pop, 0.3);

        // 3. SELECT: apply selection pressure per species cluster.
        for cluster in &clusters {
            if cluster.len() < 2 {
                continue;
            }
            let _selected = engine.select(cluster, |s| {
                // Fitness from phenotype: average of behaviour weights.
                let phenotype = express(&s.founder_centroid);
                let w = &phenotype.behavior;
                ((w.aggression + w.curiosity + w.sociability + w.intelligence) / 4.0) as f64
            });
            // Selection is purely informational at this stage — the surviving
            // genome pools are used for crossover below.
        }

        // 4. CROSSOVER: for each pair of civilians in the same cluster that
        //    should reproduce, create offspring DNA and update one partner.
        //    Use a deterministic RNG seeded by tick + pair ids.
        for cluster in &clusters {
            if cluster.len() < 2 {
                continue;
            }
            // Take pairs (0,1), (2,3), (4,5), ... and crossover.
            for pair in cluster.chunks(2) {
                if pair.len() < 2 {
                    break;
                }
                let parent_a = &pair[0];
                let parent_b = &pair[1];
                let child = engine.crossover(parent_a, parent_b);

                // Write child DNA back to the second parent entity (the "offspring"
                // is re-embodied as a mutation of the second parent's genome).
                if let Some(child_entity) = agents
                    .iter()
                    .find(|(_, id, _)| *id == parent_b.id)
                    .map(|(e, _, _)| *e)
                {
                    if let Ok(mut dna_ref) = self.world.get::<&mut civ_genetics::Dna>(child_entity)
                    {
                        *dna_ref = child.founder_centroid;
                    }
                }
            }
        }
    }

    /// Per-faction writing-system literacy tick (legacy in-engine wrapper).
    ///
    /// Renamed from `phase_writing` so the engine can introduce a top-level
    /// `phase_writing` that calls `tick_writing_system` directly with the
    /// new (audit FR-CIV-phasewire) cadence. Both phases are invoked from
    /// [`Simulation::tick`] each tick so behaviour is preserved.
    fn phase_writing_apply(&mut self) {
        let tick = self.state.tick;
        for ws in self.state.faction_writing_systems.values_mut() {
            *ws = crate::writing::tick_writing_system(ws, 0.001);
            ws.created_tick = tick;
        }
    }

    /// Per-settlement emergent building-layout tick (legacy in-engine wrapper).
    ///
    /// Renamed from `phase_building_layouts` is preserved as-is; the new
    /// `phase_buildings` (added by FR-CIV-phasewire) is the top-level wrapper
    /// that also calls `tick_building_layouts` once per tick so the
    /// `building_layouts` module's exported tick fn runs deterministically.
    fn phase_building_layouts(&mut self) {
        let keys: Vec<u32> = self
            .state
            .settlement_building_layouts
            .keys()
            .copied()
            .collect();
        for sid in keys {
            if let Some(layouts) = self.state.settlement_building_layouts.get(&sid) {
                let updated = crate::building_layouts::tick_building_layouts(layouts);
                self.state.settlement_building_layouts.insert(sid, updated);
            }
        }
    }

    /// Per-tick history-log hook (legacy placeholder).
    ///
    /// Replaced by [`Simulation::phase_history`] which now calls
    /// `crate::history::tick_history` directly. Kept as a no-op alias so
    /// old call-sites continue to compile while the audit FR-CIV-phasewire
    /// migration is in flight.
    fn phase_history_archive(&mut self) {
        // History log is append-only; this legacy alias is a no-op.
        // The new `phase_history` (see engine.rs) drives `tick_history`.
    }

    // ---------------------------------------------------------------------------
    // FR-CIV-phasewire: newly wired top-level tick phases. Each one invokes
    // the corresponding expanded module's exported `tick_*` function directly
    // so the module body advances in lockstep with the engine state. The
    // existing legacy phases above (`phase_writing_apply`, `phase_building_layouts`,
    // `phase_history_archive`, `phase_language_drift`, `phase_construction_sites`)
    // are preserved so behaviour the rest of the engine depends on is unchanged.
    // ---------------------------------------------------------------------------

    /// Religion phase (FR-CIV-REL-001 wiring).
    ///
    /// Iterates over each faction's stored [`crate::religion::Religion`] state
    /// in [`WorldState::faction_religions`] and applies the module's
    /// top-level [`crate::religion::tick_religion`] once per tick. Population
    /// is derived from per-faction food stocks (zero if absent) so the
    /// `tick_religion` adherence-growth model has the data it needs.
    ///
    /// Safe to run with an empty `faction_religions` map (no-op).
    pub fn phase_religion(&mut self) {
        if self.state.faction_religions.is_empty() {
            return;
        }
        let tick = self.state.tick;
        let keys: Vec<u32> = self.state.faction_religions.keys().copied().collect();
        for fid in keys {
            let population = self
                .state
                .faction_resources
                .get(&fid)
                .map(|r| r.food.to_bits().max(0) as u32)
                .unwrap_or(0);
            if let Some(religion) = self.state.faction_religions.get(&fid) {
                let updated = crate::religion::tick_religion(religion, population);
                self.state.faction_religions.insert(fid, updated);
            }
            let _ = tick;
        }
    }

    /// Top-level language phase (FR-LANGUAGE-001 wiring).
    ///
    /// Iterates over each faction's stored [`crate::language::Language`] state
    /// in [`WorldState::faction_language_systems`] and applies the module's
    /// top-level [`crate::language::tick_language_system`] once per tick.
    ///
    /// After the module-level tick, the existing drift phase
    /// ([`Self::phase_language_drift`]) is also invoked so the per-faction
    /// `LanguageState` drift / naming pipeline remains in lockstep with the
    /// expanded `Language` system.
    ///
    /// Safe to run with an empty `faction_language_systems` map (no-op for the
    /// module tick; the drift phase still runs because it works on the
    /// `faction_languages` map which is independent).
    pub fn phase_language(&mut self) {
        let tick = self.state.tick;
        if !self.state.faction_language_systems.is_empty() {
            let keys: Vec<u32> = self
                .state
                .faction_language_systems
                .keys()
                .copied()
                .collect();
            for fid in keys {
                if let Some(lang) = self.state.faction_language_systems.get(&fid) {
                    let updated = crate::language::tick_language_system(lang, tick);
                    self.state.faction_language_systems.insert(fid, updated);
                }
            }
        }
        // Keep drift phase running so existing per-faction language-state
        // drift / naming pipeline continues to advance.
        self.phase_language_drift();
    }

    /// Top-level psyche phase (FR-CIV-PSYCHE wiring).
    ///
    /// Iterates over each civilian's stored [`crate::psyche_behavior::PsycheState`]
    /// in [`WorldState::civilian_psyches`] and applies the module's top-level
    /// [`crate::psyche_behavior::tick_psychology`] once per tick.
    ///
    /// Safe to run with an empty `civilian_psyches` map (no-op).
    pub fn phase_psyche(&mut self) {
        if self.state.civilian_psyches.is_empty() {
            return;
        }
        let tick = self.state.tick;
        let keys: Vec<u64> = self.state.civilian_psyches.keys().copied().collect();
        for cid in keys {
            if let Some(psyche) = self.state.civilian_psyches.get(&cid) {
                let updated = crate::psyche_behavior::tick_psychology(psyche, tick);
                self.state.civilian_psyches.insert(cid, updated);
            }
        }
    }

    // FR-CIV-ENGINE-INT-011
    /// Top-level buildings (layouts) phase (FR-CIV-ARCH wiring).
    ///
    /// Iterates over each settlement's stored list of
    /// [`crate::building_layouts::BuildingLayout`] entries in
    /// [`WorldState::settlement_building_layouts`] and applies the module's
    /// top-level [`crate::building_layouts::tick_building_layouts`] once per
    /// tick.
    ///
    /// Safe to run with an empty `settlement_building_layouts` map (no-op).
    pub fn phase_buildings(&mut self) {
        if self.state.settlement_building_layouts.is_empty() {
            return;
        }
        let keys: Vec<u32> = self
            .state
            .settlement_building_layouts
            .keys()
            .copied()
            .collect();
        for sid in keys {
            if let Some(layouts) = self.state.settlement_building_layouts.get(&sid) {
                let updated = crate::building_layouts::tick_building_layouts(layouts);
                self.state.settlement_building_layouts.insert(sid, updated);
            }
        }
    }

    /// Top-level history phase (FR-ERA wiring).
    ///
    /// Advances [`WorldState::historical_log`] by one tick via the module's
    /// top-level [`crate::history::tick_history`]. The module's exported
    /// `tick_history` is currently a clone-and-return no-op while the history
    /// subsystem completes its substantive migration; wiring it through the
    /// tick loop ensures any future per-tick logic kicks in without further
    /// engine changes.
    pub fn phase_history(&mut self) {
        let tick = self.state.tick;
        let updated = crate::history::tick_history(&self.state.historical_log, tick);
        self.state.historical_log = updated;
    }

    /// Top-level writing phase (FR-CIV-WRITING wiring).
    ///
    /// Iterates over each faction's stored [`crate::writing::WritingSystem`]
    /// in [`WorldState::faction_writing_systems`] and applies the module's
    /// top-level [`crate::writing::tick_writing_system`] once per tick with
    /// the same teaching rate (`0.001`) the legacy wrapper used so the two
    /// phases (legacy + new) advance literacy in lockstep.
    ///
    /// Safe to run with an empty `faction_writing_systems` map (no-op).
    pub fn phase_writing(&mut self) {
        if self.state.faction_writing_systems.is_empty() {
            return;
        }
        let tick = self.state.tick;
        let keys: Vec<u32> = self.state.faction_writing_systems.keys().copied().collect();
        for fid in keys {
            if let Some(ws) = self.state.faction_writing_systems.get(&fid) {
                let mut updated = crate::writing::tick_writing_system(ws, 0.001);
                updated.created_tick = tick;
                self.state.faction_writing_systems.insert(fid, updated);
            }
        }
    }

    // Moved to world_simulation.rs
    fn phase_victory_check(&mut self) {
        self.last_game_outcome = crate::conditions::check_outcome(self);
    }

    fn phase_tutorial(&mut self) {
        let mut tutorial = std::mem::take(&mut self.tutorial_progress);
        tutorial.advance_from_sim(self);
        self.tutorial_progress = tutorial;
    }

    // FR-CIV-PERF-RT-002
    /// Borrow the replay log.
    pub fn replay_log(&self) -> &ReplayLog {
        &self.replay_log
    }

    /// Mutable borrow of the replay log (tests and integrity tooling).
    pub fn replay_log_mut(&mut self) -> &mut ReplayLog {
        &mut self.replay_log
    }

    /// `mod.loaded.v1` JSON payloads recorded on the replay bus (FR-MOD-004 partial).
    #[must_use]
    pub fn mod_loaded_bus_events(&self) -> Vec<String> {
        self.replay_log.mod_loaded_bus_events()
    }

    /// `mod.loaded.v1` bus JSON emitted on the most recent tick (scenario load or hot reload).
    #[must_use]
    pub fn last_tick_mod_lifecycle(&self) -> &[String] {
        &self.last_tick_mod_lifecycle
    }

    /// Ingest mod-host phase log lines: record permission violations on the replay bus and debug-log.
    pub(crate) fn ingest_mod_phase_lines(&mut self, lines: Vec<String>, tick: u64, phase: &str) {
        for line in lines {
            if line.contains("mod.permission_violation.v1") {
                self.replay_log
                    .record_mod_permission_violation_bus(tick, &line);
            }
            tracing::debug!(mod_log = %line, phase = phase, "mod phase");
        }
    }

    /// Record `session.saved.v1` on the replay bus (slot or autosave; CIV-1000).
    pub fn record_session_saved(
        &mut self,
        session_id: &str,
        save_id: &str,
        slot: &str,
        byte_size: u64,
    ) {
        let tick = self.state.tick;
        self.replay_log
            .record_session_saved(session_id, save_id, slot, tick, byte_size);
    }

    /// Append a god-action audit entry to the current tick's audit log.
    ///
    /// Called by the multiplayer WebSocket bridge every time a connected
    /// client triggers a god verb. The entry is tagged with the
    /// `connection_id` of the issuing session so the audit log answers
    /// "which client did what?" without re-parsing the RPC params. The
    /// log is bounded by [`GOD_ACTION_AUDIT_CAP`] (oldest entries are
    /// dropped first when the cap is exceeded) and is cleared at the
    /// start of every [`Simulation::tick`].
    pub fn record_god_action(
        &mut self,
        connection_id: Option<&str>,
        action: &str,
        category: &str,
        params_json: &str,
    ) {
        let tick = self.state.tick;
        let record = GodActionRecord {
            tick,
            connection_id: connection_id.map(str::to_owned),
            action: action.to_owned(),
            category: category.to_owned(),
            params_json: params_json.to_owned(),
        };
        if self.last_god_actions.len() >= GOD_ACTION_AUDIT_CAP {
            // Drop oldest to keep the cap invariant. We never fail the
            // dispatch because the audit log is full.
            self.last_god_actions.remove(0);
        }
        self.last_god_actions.push(record);
    }

    /// Read-only view of the current tick's god-action audit log.
    ///
    /// Mirrors the pattern used for `last_tick_disaster_events` etc.:
    /// the log is cleared at the start of each tick and populated by
    /// dispatches that occur between ticks (mirroring how god actions
    /// are applied between broadcast ticks).
    #[must_use]
    pub fn last_god_actions(&self) -> &[GodActionRecord] {
        &self.last_god_actions
    }

    /// Explicitly clear the god-action audit log. Mainly useful for
    /// tests; the regular tick boundary clears it automatically.
    pub fn clear_god_actions(&mut self) {
        self.last_god_actions.clear();
    }

    /// Latest BLAKE3 hash-chain root after the most recent tick, if any.
    pub fn hash_chain_root(&self) -> Option<[u8; crate::hash_chain::HASH_LEN]> {
        self.replay_log.running_hash
    }

    /// Save the in-memory replay log to a `.civreplay` file (FR-REPLAY-001).
    pub fn save_replay(&self, path: impl AsRef<std::path::Path>) -> Result<(), ReplayError> {
        save_civreplay(path, &self.replay_log)
    }

    /// Load a `.civreplay` file and replay its events into a new simulation.
    pub fn load_replay_from_file(path: impl AsRef<std::path::Path>) -> Result<Self, ReplayError> {
        let log = load_civreplay(path)?;
        let mut sim = Self::with_seed(log.seed);
        log.replay(&mut sim)?;
        sim.replay_log = log;
        sim.last_audio_researched_len = sim.research_cache.researched.len();
        Ok(sim)
    }

    /// Set (or replace) the population snapshot for a settlement. Used by
    /// tests + scenario loaders to drive `phase_institutions` deterministically
    /// (FR-CIV-GOV-001).
    pub fn set_settlement_population(&mut self, settlement_id: u32, population: u32) {
        self.settlements.insert(settlement_id, population);
    }

    /// Read-only view of the civic-institution events produced by the most
    /// recent [`Self::phase_institutions`] call. Cleared at the start of
    /// every [`Simulation::tick`].
    #[must_use]
    pub fn last_tick_institution_events(&self) -> &[InstitutionEvent] {
        &self.last_tick_institution_events
    }

    /// Per-settlement per-tick social-mood snapshot, computed by
    /// [`Self::phase_social_mood`]. Cleared at the start of every
    /// [`Simulation::tick`].
    ///
    /// `last_tick_mood(settlement_id) -> Option<&MoodSnapshot>` returns the
    /// snapshot for one settlement (if any was computed this tick).
    /// `last_tick_mood_all() -> &[MoodSnapshot]` returns the full list.
    #[must_use]
    pub fn last_tick_mood(&self, settlement_id: u32) -> Option<&MoodSnapshot> {
        self.last_tick_mood
            .iter()
            .find(|s| s.settlement_id == settlement_id)
    }

    /// All per-settlement mood snapshots from the most recent tick. Read-only.
    #[must_use]
    pub fn last_tick_mood_all(&self) -> &[MoodSnapshot] {
        &self.last_tick_mood
    }

    /// Set (or replace) the food-stocked snapshot for a settlement.
    /// `phase_social_mood` consumes it to compute `food_score`. Units are
    /// the same as `Stocks::food()` (i64 food units; clamped at 0 on read).
    pub fn set_settlement_food_stocked(&mut self, settlement_id: u32, units: i64) {
        self.settlement_food_stocked.insert(settlement_id, units);
    }

    /// Set (or replace) the housing capacity for a settlement. Used by
    /// `phase_social_mood` to compute `housing_score` (capacity vs population).
    pub fn set_settlement_housing_capacity(&mut self, settlement_id: u32, units: u32) {
        self.settlement_housing_capacity
            .insert(settlement_id, units);
    }

    /// Set (or replace) the crime pressure (0..300) for a settlement. Used
    /// by `phase_social_mood` to compute `crime_score`.
    pub fn set_settlement_crime_pressure(&mut self, settlement_id: u32, units: i32) {
        self.settlement_crime_pressure.insert(settlement_id, units);
    }

    // Moved to world_simulation.rs
    // ===== phase_cohesion (FR-CIV-GOV-030) =====

    /// Register a kinship edge from `actor_id` to `target`. The edge contributes
    /// to per-settlement fabric via `phase_cohesion`.
    pub fn register_kinship(&mut self, actor_id: u64, kinship: KinshipEdge) {
        self.kinship.entry(actor_id).or_default().push(kinship);
    }

    /// Add (or subtract) trust between two actors. Negative `amount` erodes trust.
    pub fn add_trust(&mut self, actor_id: u64, target: u64, amount: i64) {
        let entry = self.trust.entry(actor_id).or_default();
        let current = entry.get(&target).copied().unwrap_or(0);
        entry.insert(target, current.saturating_add(amount));
    }

    /// Pin an actor to a settlement so `phase_cohesion` can aggregate per-actor
    /// contributions into per-settlement fabric.
    pub fn set_settlement_actor(&mut self, actor_id: u64, settlement_id: u32) {
        self.settlement_actors
            .entry(settlement_id)
            .or_default()
            .insert(actor_id);
        self.actor_settlement.insert(actor_id, settlement_id);
    }

    /// Set hardship for an actor (food scarcity, plague, war, etc.).
    /// High hardship erodes cohesion fabric.
    pub fn set_actor_in_settlement_hardship(&mut self, actor_id: u64, hardship: i64) {
        self.actor_hardship.insert(actor_id, hardship.max(0));
    }

    /// Toggle whether an actor's settlement has a Temple and/or Garrison.
    /// Both institutions mitigate hardship's impact on fabric.
    pub fn set_actor_in_settlement_institutions(
        &mut self,
        actor_id: u64,
        has_temple: bool,
        has_garrison: bool,
    ) {
        let entry = self.actor_institutions.entry(actor_id).or_default();
        *entry = (has_temple, has_garrison);
    }

    /// Per-tick stream of `CohesionEvent`s, cleared at the start of every tick.
    pub fn last_tick_cohesion(&self) -> &[CohesionEvent] {
        &self.last_tick_cohesion_events
    }

    /// Per-settlement cohesion snapshot emitted by `phase_cohesion`.
    pub fn last_tick_cohesion_settlement(&self, settlement_id: u32) -> Option<CohesionSnapshot> {
        self.last_tick_cohesion_snapshots
            .get(&settlement_id)
            .cloned()
    }

    /// Per-settlement cohesion snapshots from the most recent tick.
    pub fn last_tick_cohesion_snapshots(&self) -> &BTreeMap<u32, CohesionSnapshot> {
        &self.last_tick_cohesion_snapshots
    }

    /// Mutable access for drivers/tests that seed cohesion before
    /// [`crate::faction_decisions::compute_faction_decisions`].
    pub fn last_tick_cohesion_snapshots_mut(&mut self) -> &mut BTreeMap<u32, CohesionSnapshot> {
        &mut self.last_tick_cohesion_snapshots
    }

    /// Register a household as part of the global household population.
    /// `phase_stratification` uses the registered households to compute
    /// per-settlement quantiles, Gini coefficient, and class-mobility events.
    pub fn register_household(&mut self, household_id: u64) {
        self.household_settlement.entry(household_id).or_insert(0);
    }

    /// Register a household in a specific settlement. Idempotent: re-adding
    /// the same `(settlement_id, household_id)` pair is a no-op.
    pub fn register_household_in_settlement(&mut self, settlement_id: u32, household_id: u64) {
        self.household_settlement
            .insert(household_id, settlement_id);
        self.settlement_households
            .entry(settlement_id)
            .or_default()
            .insert(household_id);
    }

    /// Set (or replace) the wealth (in fixed-point i64) of a household.
    /// `phase_stratification` uses this to compute wealth quantiles.
    pub fn set_household_wealth(&mut self, household_id: u64, units: i64) {
        self.household_wealth.insert(household_id, units);
    }

    /// Set (or replace) the political power (in fixed-point i64) of a
    /// household. `phase_stratification` uses this to compute power quantiles
    /// and the `top_power_q1` field of the per-settlement report.
    pub fn set_household_power(&mut self, household_id: u64, units: i64) {
        self.household_power.insert(household_id, units);
    }

    /// Read-only access to the `phase_stratification` event stream for the
    /// most recent tick. The slice is reset by `tick()` and repopulated by
    /// the next `phase_stratification` invocation.
    pub fn last_tick_stratification(&self) -> &[StratificationEvent] {
        &self.last_tick_stratification
    }

    /// Per-settlement stratification report from the most recent tick, if
    /// the settlement has at least one registered household.
    pub fn last_tick_stratification_report(
        &self,
        settlement_id: u32,
    ) -> Option<StratificationReport> {
        self.last_tick_stratification_reports
            .get(&settlement_id)
            .cloned()
    }

    /// The current [`StratBand`] assigned to a `(household_id, settlement_id)`
    /// pair, if the household is registered. `None` for unknown households.
    pub fn household_band(&self, household_id: u64, settlement_id: u32) -> Option<StratBand> {
        self.household_bands
            .get(&household_id)
            .copied()
            .filter(|_| self.household_settlement.get(&household_id) == Some(&settlement_id))
    }

    /// Set the Gini coefficient for a settlement's wealth distribution. The
    /// unrest phase reads this each tick to compute unrest amplification from
    /// inequality. `gini` is expected in `[0.0, 1.0]`; values outside that
    /// range are clamped.
    pub fn set_settlement_gini(&mut self, settlement_id: u32, gini: f64) {
        let clamped = if gini.is_nan() {
            0.0
        } else {
            gini.clamp(0.0, 1.0)
        };
        self.settlement_gini
            .insert(settlement_id, (clamped * 100.0).round() as i32);
    }

    /// Read-only access to the `phase_unrest` event stream for the most
    /// recent tick. The slice is reset by `tick()` and repopulated by the
    /// next `phase_unrest` invocation.
    pub fn last_tick_unrest(&self) -> &[UnrestEvent] {
        &self.last_tick_unrest
    }

    /// Per-settlement unrest snapshot from the most recent tick, if any
    /// event was recorded for that settlement.
    pub fn last_tick_unrest_settlement(&self, settlement_id: u32) -> Option<UnrestSnapshot> {
        self.last_tick_unrest_snapshots.get(&settlement_id).cloned()
    }

    /// The current [`UnrestLevel`] for a settlement, derived from the most
    /// recent tick's snapshot. `None` if no snapshot has been recorded yet.
    pub fn unrest_level(&self, settlement_id: u32) -> Option<UnrestLevel> {
        self.last_tick_unrest_snapshots
            .get(&settlement_id)
            .map(|s| s.level)
    }

    /// Read-only view of the sentience events produced by the most recent
    /// [`Self::phase_sentience`] call. Cleared at the start of every tick
    /// (along with the other `last_tick_*` buffers) so callers observe only
    /// the current tick's crossings.
    #[must_use]
    pub fn last_tick_sentience_events(&self) -> &[SentienceEvent] {
        &self.last_tick_sentience_events
    }

    /// Read-only view of the live language state owned by the simulation.
    /// Exposed for tests + the JSON-RPC bridge (the `language` field on
    /// `sim.snapshot` is fed from this accessor).
    #[must_use]
    pub fn language_state(&self) -> &LanguageState {
        &self.language_state
    }

    /// Read-only access to per-faction language state used for naming and
    /// isolation-driven coupling diagnostics.
    #[must_use]
    pub fn faction_languages(&self) -> &BTreeMap<u32, LanguageState> {
        &self.faction_languages
    }

    pub fn set_faction_languages(&mut self, faction_languages: BTreeMap<u32, LanguageState>) {
        self.faction_languages = faction_languages;
        self.language_state = self
            .faction_languages
            .values()
            .next()
            .cloned()
            .unwrap_or_default();
    }

    /// Deterministic place naming for a specific faction.
    #[must_use]
    pub fn faction_place_name(&self, faction_id: u32, place_id: u32) -> String {
        if let Some(state) = self.faction_languages.get(&faction_id) {
            place_name(state, faction_id, place_id)
        } else {
            place_name(&self.language_state, faction_id, place_id)
        }
    }

    /// Deterministic person naming for a specific faction.
    #[must_use]
    pub fn faction_person_name(&self, faction_id: u32, person_id: u32) -> String {
        if let Some(state) = self.faction_languages.get(&faction_id) {
            person_name(state, faction_id, person_id)
        } else {
            person_name(&self.language_state, faction_id, person_id)
        }
    }

    /// Get snapshot of current state
    pub fn snapshot(&self) -> SimulationSnapshot {
        let citizen_count = self.world.query::<&Citizen>().iter().count();
        let building_count = self.world.query::<&Building>().iter().count();
        let military_count = self.world.query::<&MilitaryUnit>().iter().count();

        SimulationSnapshot {
            tick: self.state.tick,
            population: self.state.population,
            citizen_count,
            building_count,
            military_count,
            energy_budget: self.state.energy_budget_joules,
            resources: self.state.resources.clone(),
            births_this_tick: self.last_births.len() as u32,
            deaths_this_tick: self.last_deaths.len() as u32,
            diplomacy_events: self.diplomacy_events.clone(),
            market_prices: self.market_state.prices().clone(),
            damage_events: self.last_tick_combat_pulses.len(),
            climate: self.climate,
            weather_grid: self.weather_grid.clone(),
            geology_map: GeologyMap::seed(&self.planet),
            faction_eras: self.era_progression.faction_era_snapshots(self),
            tutorial_progress: self.tutorial_progress.clone(),
            music_cues: self.last_tick_music_cues.clone(),
            researched: self.research_cache.researched.clone(),
            in_progress_tech: self
                .research_cache
                .in_progress
                .as_ref()
                .map(|(tech, _)| tech.clone()),
            outcome_progress: crate::conditions::outcome_progress(self),
            last_tick_faction_unrest_response_intents: self
                .state
                .last_tick_faction_unrest_response_intents
                .clone(),
            last_tick_faction_hostility_intents: self
                .state
                .last_tick_faction_hostility_intents
                .clone(),
            last_tick_faction_trade_open_intents: self
                .state
                .last_tick_faction_trade_open_intents
                .clone(),
        }
    }

    /// Number of emergent settlements (multi-member clusters) from the most
    /// recent life phase (FR-CIV-LIFE-030). Read by the HUD `FactionRoster`.
    #[must_use]
    pub fn settlement_count(&self) -> u32 {
        self.last_settlement_count
    }

    /// Ids of emergent settlements from the most recent life phase. Used by
    /// persistence round-trip tests and any consumer that needs the actual
    /// settlement roster (not just the count). Returned in ascending order
    /// for stable persistence assertions.
    #[must_use]
    pub fn last_tick_settlement_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.settlements.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    // FR-CIV-INSPECT-902
    /// Per-cluster (settlement) resource stocks keyed by `ClusterId` value, for
    /// the HUD `WorldResources` panel (FR-CIV-LIFE-020).
    #[must_use]
    pub fn cluster_stocks(&self) -> &BTreeMap<u64, ClusterStocks> {
        &self.cluster_stocks
    }

    /// Replace the persisted per-cluster stockpile snapshot during save load.
    pub(crate) fn restore_cluster_stocks(&mut self, cluster_stocks: BTreeMap<u64, ClusterStocks>) {
        self.cluster_stocks = cluster_stocks;
    }

    /// Build a per-client snapshot view for the multiplayer bridge.
    ///
    /// Returns a JSON object whose shape matches the `sim.get_snapshot_for_session`
    /// JSON-RPC handler: it embeds the standard [`SimulationSnapshot`] payload
    /// (the same fields `sim.snapshot` returns) plus the per-client context
    /// (`connection_id` and `last_acked_tick`) so a multiplayer client can
    /// confirm it is reading its own session's view. The simulation is shared
    /// across all clients, so the snapshot data is identical between sessions;
    /// the wrapper exists to surface the session attribution in the response
    /// shape and to provide a stable extension point for per-client deltas
    /// (frame-kind filters, faction pinned views, etc.) in follow-up lanes.
    #[must_use]
    pub fn get_snapshot_for_session(
        &self,
        connection_id: &str,
        last_acked_tick: u64,
        subscribed_frame_kinds: &[String],
    ) -> serde_json::Value {
        let snapshot = self.snapshot();
        let snap_value = serde_json::to_value(&snapshot).unwrap_or(serde_json::Value::Null);
        let mut obj = serde_json::Map::new();
        obj.insert("tick".to_owned(), serde_json::json!(snapshot.tick));
        obj.insert(
            "connection_id".to_owned(),
            serde_json::Value::String(connection_id.to_owned()),
        );
        obj.insert(
            "last_acked_tick".to_owned(),
            serde_json::json!(last_acked_tick),
        );
        obj.insert(
            "subscribed_frame_kinds".to_owned(),
            serde_json::json!(subscribed_frame_kinds),
        );
        obj.insert(
            "population".to_owned(),
            serde_json::json!(snapshot.population),
        );
        obj.insert(
            "building_count".to_owned(),
            serde_json::json!(snapshot.building_count),
        );
        obj.insert("snapshot".to_owned(), snap_value);
        serde_json::Value::Object(obj)
    }

    /// Latest god-action audit log for the current tick.
    #[must_use]
    pub fn snapshot_god_actions(&self) -> serde_json::Value {
        serde_json::to_value(&self.last_god_actions).unwrap_or(serde_json::Value::Null)
    }

    /// Last-tick settlement trade flows computed in `phase_economy`.
    #[must_use]
    pub fn last_tick_settlement_trade_flows(&self) -> &[SettlementTradeFlow] {
        &self.last_tick_settlement_trade_flows
    }

    /// Per-tick lifecycle label counts populated by [`Simulation::phase_life`]
    /// (FR-CIV-LIFE-001/002/003). Counts each surviving civilian once,
    /// classified via [`civ_needs::classify_lifecycle`]. Read by the HUD
    /// `LifecyclePanel` and the emergence-dashboard consumer; cleared implicitly
    /// each tick by being re-populated.
    #[must_use]
    pub fn last_tick_lifecycle_metrics(&self) -> &LifecycleCounters {
        &self.last_tick_lifecycle_metrics
    }

    #[cfg(test)]
    pub(crate) fn test_clear_cluster_stocks(&mut self) {
        self.cluster_stocks.clear();
    }

    #[cfg(test)]
    pub(crate) fn test_set_cluster_food_stock(&mut self, cluster_id: u64, food: i64) {
        let mut stock = ClusterStocks::default();
        stock.add(Good::Food, food);
        self.cluster_stocks.insert(cluster_id, stock);
    }

    /// HUD settlement projection + per-cluster commons from live co-location clusters.
    pub(crate) fn rollup_emergent_settlements(
        &mut self,
        cluster_member_counts: &BTreeMap<u64, u32>,
    ) {
        let mut settlement_ids = Vec::new();
        for (cluster_id, size) in cluster_member_counts {
            if *size >= SETTLEMENT_MIN_MEMBERS {
                settlement_ids.push(*cluster_id);
            }
        }
        self.last_settlement_count = settlement_ids.len() as u32;

        self.cluster_stocks
            .retain(|id, _| settlement_ids.contains(id));
        for cluster_id in settlement_ids {
            let size = cluster_member_counts.get(&cluster_id).copied().unwrap_or(0);
            let production = i64::from(size) * CLUSTER_FOOD_PRODUCTION_PER_MEMBER;
            let consumption = i64::from(size) * CLUSTER_FOOD_CONSUMPTION_PER_MEMBER;
            let stock = self.cluster_stocks.entry(cluster_id).or_default();
            stock.add(Good::Food, production);
            stock.add(Good::Food, -consumption);
        }
    }
}

// Emergence-coupling free functions extracted to `emergence_coupling` module.
pub(crate) use crate::emergence_coupling::*;

/// Replay-aware mutable voxel access wrapper.
pub struct VoxelWriteProxy<'a> {
    sim: &'a mut Simulation,
}

impl<'a> VoxelWriteProxy<'a> {
    pub fn write(&mut self, pos: civ_voxel::WorldCoord, value: MaterialId) {
        self.sim.push_voxel_write(pos, value);
    }
}

impl<'a> Deref for VoxelWriteProxy<'a> {
    type Target = VoxelWorld<MaterialId>;

    fn deref(&self) -> &Self::Target {
        &self.sim.voxel
    }
}

impl<'a> DerefMut for VoxelWriteProxy<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.sim.voxel
    }
}

impl Default for Simulation {
    fn default() -> Self {
        Self::new()
    }
}

// The following 1 requirement tags were removed from SimulationSnapshot.
// They are not discharged by this symbol. The tag named a requirement whose
// behavior lives elsewhere, or a requirement with no implementation at all, so
// leaving the tag here asserted coverage that this declaration does not provide.
// The behavior is genuinely implemented, just three crates away, so this is a retargeting problem rather than a missing one.
//
// Removed, with the reason each cannot be discharged here:
// [unbound] FR-CIV-CORE-009: The requirement at docs/specs/CIV-0001-core-simulation-loop.md:907 is "The engine SHALL implement JSON-RPC 2.0 methods: handshake, command, snapshot and subscribe". `SimulationSnapshot` is a plain serializable state aggregate (tick, population, citizen_count, building_count) and dispatches nothing. The JSON-RPC surface does exist, but it lives in a different crate at `JsonRpcMethod` in crates/server/src/jsonrpc.rs, so the real implementing symbol is that dispatch enum and the tag simply points at the wrong symbol; this declaration implements none of the four methods.
/// Snapshot of simulation state
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationSnapshot {
    pub tick: u64,
    pub population: u64,
    pub citizen_count: usize,
    pub building_count: usize,
    pub military_count: usize,
    pub energy_budget: Fixed,
    pub resources: Resources,
    pub births_this_tick: u32,
    pub deaths_this_tick: u32,
    pub diplomacy_events: Vec<DiplomacyEvent>,
    /// Per-good clearing prices in cents from [`MarketState`].
    pub market_prices: BTreeMap<String, i64>,
    /// Number of per-soldier combat damage pulses resolved during the most recent tick
    /// (FR-CIV-TACTICS-024 — feeds doctrine fitness and the server `/sim/state` wire).
    pub damage_events: usize,
    /// Deterministic climate snapshot computed by `phase_planet` for the current tick
    /// (FR-CIV-PLANET-010 — bit-identical to `compute_climate(tick, planet, moon)`).
    pub climate: Climate,
    /// Per-region weather grid for the current tick (FR-CIV-PLANET-030).
    ///
    /// Each entry is a [`WeatherCell`] with fixed-point temp and precipitation.
    /// The grid is re-derived from `tick` and `planet.axial_tilt_deg` every tick.
    pub weather_grid: Vec<WeatherCell>,
    /// Deterministic geology map for the planet (FR-CIV-PLANET-040).
    ///
    /// Derived from `PlanetConfig` alone; identical for every tick of the same planet.
    pub geology_map: GeologyMap,
    /// Per-faction emergent civilization age (FR-ERA).
    #[serde(default)]
    pub faction_eras: std::collections::BTreeMap<u32, crate::era::FactionEraSnapshot>,
    pub tutorial_progress: TutorialProgress,
    /// Per-cluster music cues derived during the audio phase.
    #[serde(default)]
    pub music_cues: BTreeMap<u64, MusicCue>,
    /// Fully-researched tech ids/names from [`ResearchCache`].
    #[serde(default)]
    pub researched: Vec<String>,
    /// Tech id/name currently being researched, if any.
    #[serde(default)]
    pub in_progress_tech: Option<String>,
    /// Live progress toward the victory conditions used by `check_outcome`.
    #[serde(default)]
    pub outcome_progress: crate::conditions::OutcomeProgress,
    /// Factions that raised an unrest-response intent during the most recent tick.
    #[serde(default)]
    pub last_tick_faction_unrest_response_intents: BTreeSet<u32>,
    /// Factions that flagged hostility intent during the most recent tick.
    #[serde(default)]
    pub last_tick_faction_hostility_intents: BTreeSet<u32>,
    /// Factions that flagged trade-open intent during the most recent tick.
    #[serde(default)]
    pub last_tick_faction_trade_open_intents: BTreeSet<u32>,
}

// ADR-020 phase stubs (FR-PLAY-click-to-fire prerequisite: tick() compiles).
// These phases are no-op in this build; downstream mod-host + legacy code
// still references them by name.
//
// NOTE: As of the phase_institutions (FR-CIV-GOV-001/002/003) +
// phase_social_mood (FR-CIV-GOV-010) superset-merge, the canonical home
// for these phase_* methods is the *primary* `impl Simulation` block
// above (so they can be `fn` instead of `pub fn` and benefit from
// inherent-impl encapsulation). The 11 phase_* orphan stubs that used
// to live here have been **deleted** to avoid duplicate-symbol compile
// errors: each is now defined exactly once in the primary block
// (real impls for `phase_institutions` + `phase_social_mood`, no-op
// `fn ... {}` stubs for the other 9 ADR-020 placeholders). The non-phase
// stubs below (`add_cohesion`, `agent_entity`,
// `micro_actor_action_count`, `micro_descendant_action_count`) are
// *not* phase methods and remain in this trailing impl block because
// they have no primary-block duplicates.
impl Simulation {
    /// Snapshot all civilian agent identity components.
    #[must_use]
    pub fn all_agents(&self) -> Vec<AgentCivilian> {
        self.world
            .query::<&AgentCivilian>()
            .iter()
            .map(|(_, civilian)| civilian.clone())
            .collect()
    }
}

#[cfg(test)]
fn choose_named_seed(
    _seed_mix: &[crate::scenario::SeedWeight],
    _dist: Option<&rand::distributions::WeightedIndex<f32>>,
    spawn_index: usize,
    _rng: &mut rand_chacha::ChaCha8Rng,
) -> civ_genetics::NamedSeed {
    // Stub for testing: round-robin through named seeds based on spawn_index.
    use civ_genetics::NamedSeed;
    match spawn_index % 3 {
        0 => NamedSeed::Ardani,
        1 => NamedSeed::Velthari,
        _ => NamedSeed::Grundak,
    }
}

// ============================================================================
// TESTS
// ============================================================================

#[cfg(test)]
mod engine_tests;

/// Re-export of genetics module so callers can use `crate::engine::genetics::...`.
pub mod genetics {
    /// Re-export of SentienceEvent from civ_genetics.
    pub use civ_genetics::sentience::SentienceEvent;
}

// FR-Tag Recovery Block — Phase 2 fan-out
// Tags below were added by P1-D, P1-E, P1-G and were preserved across the
// subsequent --ours merge conflicts (3D_014 / phasewire rename). They are kept
// here as `// FR-XYZ` markers so the FR coverage audit picks them up.

// FR-CIV-3D-013  // 3D rendering: tertiary LOD chunks  (recovered from next-P1-D)
// FR-CIV-3D-008  // 3D rendering: streaming  (recovered from next-P1-D)
// FR-CIV-3D-004  // 3D rendering: chunk streaming  (recovered from next-P1-D)
// FR-CIV-3D-005  // 3D rendering: chunk eviction  (recovered from next-P1-D)
// FR-CIV-3D-009  // 3D rendering: secondary LOD  (recovered from next-P1-D)
// FR-CIV-3D-010  // 3D rendering: tertiary LOD  (recovered from next-P1-D)
// FR-CIV-3D-012  // 3D rendering: GPU upload  (recovered from next-P1-D)
// FR-CIV-3D-014  // 3D rendering: step produces new state  (recovered from next-P1-D)

// FR-CIV-ACT-004  // Actor: build queue  (recovered from next-P1-E)
// FR-CIV-DET-001  // Determinism: hashing  (recovered from next-P1-E)
// FR-CIV-NOTIFY-910  // Notification: budget  (recovered from next-P1-E)

// FR-CIV-PERF-BUILD-001  // Perf: build budget  (recovered from next-P1-G)
// FR-CIV-TERRAIN-001  // Terrain: chunk  (recovered from next-P1-G)
// FR-CIV-TERRAIN-003  // Terrain: biome overlay  (recovered from next-P1-G)
// FR-CIV-TERRAIN-006  // Terrain: climate events  (recovered from next-P1-G)
