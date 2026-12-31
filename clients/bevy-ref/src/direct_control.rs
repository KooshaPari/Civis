#![cfg(feature = "bevy")]

//! Tier 3 direct control pin (F8).
//!
//! A player who has selected an entity in the viewport can pin direct control
//! to it from the left inspector. While pinned:
//!
//! * `W/A/S/D` (or arrow keys) move the possessed entity across the active
//!   terrain heightfield, seating it on [`crate::terrain::terrain_height`].
//! * [`CameraRig::target`] tracks the possessed entity, while camera WASD pan
//!   is suppressed (orbit/zoom/tilt remain available).
//! * `F8` or `Esc` releases the pin cleanly, leaving the entity where it stands.
//!
//! Input is synthetic-friendly: all systems read `ButtonInput` resources only
//! and never touch a window, cursor or OS focus, so headless Bevy `App` tests
//! can drive the whole pin lifecycle.

use bevy::prelude::*;

use crate::camera::CameraRig;
use crate::terrain::terrain_height;

/// Default movement speed in world metres per second.
pub const DIRECT_CONTROL_DEFAULT_SPEED: f32 = 18.0;

/// Direct-control possession state for the currently selected entity.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct DirectControlPin {
    /// Possessed Bevy entity, if any.
    pub entity: Option<Entity>,
    /// Movement speed in world metres per second.
    pub speed: f32,
}

impl Default for DirectControlPin {
    fn default() -> Self {
        Self {
            entity: None,
            speed: DIRECT_CONTROL_DEFAULT_SPEED,
        }
    }
}

impl DirectControlPin {
    /// True while an entity is possessed.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.entity.is_some()
    }

    /// Pin direct control to `entity` with the default speed.
    pub fn possess(&mut self, entity: Entity) {
        self.entity = Some(entity);
        self.speed = DIRECT_CONTROL_DEFAULT_SPEED;
    }

    /// Release the pin, clearing the possessed entity.
    pub fn release(&mut self) {
        self.entity = None;
    }

    /// Player-facing button label for the left inspector.
    #[must_use]
    pub fn button_label(&self) -> &'static str {
        if self.is_active() {
            "Release (F8)"
        } else {
            "Direct Control (F8)"
        }
    }
}

/// Plugin wiring the direct-control input, movement and camera follow systems.
pub struct DirectControlPlugin;

impl Plugin for DirectControlPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DirectControlPin>().add_systems(
            Update,
            (
                toggle_direct_control_from_keyboard,
                move_pinned_entity,
                follow_pinned_entity_with_camera,
            )
                .chain(),
        );
    }
}

/// Toggle the pin on `F8`, or release it on `F8`/`Escape`.
///
/// `F8` pins the current [`crate::game_ui::SelectedEntity`] when idle, and
/// releases when already pinned. `Escape` only releases.
pub fn toggle_direct_control_from_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    selected: Option<Res<crate::game_ui::SelectedEntity>>,
    mut pin: ResMut<DirectControlPin>,
) {
    if keys.just_pressed(KeyCode::Escape) {
        if pin.is_active() {
            pin.release();
            info!("[direct-control] released (Esc)");
        }
        return;
    }
    if !keys.just_pressed(KeyCode::F8) {
        return;
    }
    if pin.is_active() {
        pin.release();
        info!("[direct-control] released (F8)");
    } else if let Some(entity) = selected.and_then(|s| s.entity) {
        pin.possess(entity);
        info!("[direct-control] possessed {entity:?} (F8)");
    }
}

/// Pin/release the currently selected entity from the left inspector button.
#[must_use]
pub fn direct_control_button_result(
    clicked: bool,
    has_selection: bool,
    pin: &DirectControlPin,
) -> Option<bool> {
    if !clicked {
        return None;
    }
    if pin.is_active() {
        Some(false)
    } else if has_selection {
        Some(true)
    } else {
        None
    }
}

/// Move the possessed entity with WASD (or arrows), seated on the terrain.
///
/// Movement uses the camera yaw basis so `W` always moves away from the
/// viewer, matching the normal camera pan directions.
pub fn move_pinned_entity(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    rig: Res<CameraRig>,
    pin: Res<DirectControlPin>,
    mut transforms: Query<&mut Transform>,
) {
    let Some(entity) = pin.entity else {
        return;
    };
    let Ok(mut transform) = transforms.get_mut(entity) else {
        return;
    };
    let yaw = rig.yaw;
    let forward = Vec3::new(-yaw.sin(), 0.0, -yaw.cos()).normalize();
    let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin()).normalize();
    let mut move_dir = Vec3::ZERO;
    if keys.pressed(KeyCode::KeyW) || keys.pressed(KeyCode::ArrowUp) {
        move_dir += forward;
    }
    if keys.pressed(KeyCode::KeyS) || keys.pressed(KeyCode::ArrowDown) {
        move_dir -= forward;
    }
    if keys.pressed(KeyCode::KeyD) || keys.pressed(KeyCode::ArrowRight) {
        move_dir += right;
    }
    if keys.pressed(KeyCode::KeyA) || keys.pressed(KeyCode::ArrowLeft) {
        move_dir -= right;
    }
    if move_dir.length_squared() <= 0.0 {
        // Still keep the entity seated on terrain if the heightfield changed.
        transform.translation.y = terrain_height(transform.translation.x, transform.translation.z);
        return;
    }
    let speed = pin.speed.max(0.0);
    transform.translation += move_dir.normalize() * speed * time.delta_secs();
    transform.translation.y = terrain_height(transform.translation.x, transform.translation.z);
}

/// Lock the camera rig target onto the possessed entity while pinned.
pub fn follow_pinned_entity_with_camera(
    pin: Res<DirectControlPin>,
    transforms: Query<&Transform>,
    mut rig: ResMut<CameraRig>,
) {
    let Some(entity) = pin.entity else {
        return;
    };
    if let Ok(transform) = transforms.get(entity) {
        rig.target = transform.translation;
    }
}

/// True while camera WASD pan must be suppressed.
#[must_use]
pub fn camera_pan_suppressed(pin: Option<&DirectControlPin>) -> bool {
    pin.is_some_and(DirectControlPin::is_active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::app::ScheduleRunnerPlugin;
    use std::time::Duration;

    fn headless_app() -> App {
        let mut app = App::new();
        app.add_plugins(ScheduleRunnerPlugin::run_once())
            .insert_resource(Time::<()>::default())
            .insert_resource(ButtonInput::<KeyCode>::default())
            .insert_resource(CameraRig::default())
            .init_resource::<crate::game_ui::SelectedEntity>()
            .add_plugins(DirectControlPlugin);
        app
    }

    fn advance(app: &mut App, dt: f32, pressed: &[KeyCode]) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
        for &key in pressed {
            keys.press(key);
        }
        app.update();
    }

    #[test]
    fn pin_defaults_and_button_labels() {
        let mut pin = DirectControlPin::default();
        assert!(!pin.is_active());
        assert_eq!(pin.button_label(), "Direct Control (F8)");
        let entity = Entity::from_bits(7);
        pin.possess(entity);
        assert_eq!(pin.entity, Some(entity));
        assert_eq!(pin.speed, DIRECT_CONTROL_DEFAULT_SPEED);
        assert_eq!(pin.button_label(), "Release (F8)");
        pin.release();
        assert!(!pin.is_active());
    }

    #[test]
    fn button_result_requires_selection_when_idle() {
        let pin = DirectControlPin::default();
        assert_eq!(direct_control_button_result(false, true, &pin), None);
        assert_eq!(direct_control_button_result(true, false, &pin), None);
        assert_eq!(direct_control_button_result(true, true, &pin), Some(true));
        let active = DirectControlPin {
            entity: Some(Entity::from_bits(1)),
            ..DirectControlPin::default()
        };
        assert_eq!(direct_control_button_result(true, false, &active), Some(false));
        assert_eq!(direct_control_button_result(true, true, &active), Some(false));
    }

    #[test]
    fn camera_pan_suppression_tracks_pin() {
        let pin = DirectControlPin::default();
        assert!(!camera_pan_suppressed(Some(&pin)));
        assert!(!camera_pan_suppressed(None));
        let active = DirectControlPin {
            entity: Some(Entity::from_bits(1)),
            ..DirectControlPin::default()
        };
        assert!(camera_pan_suppressed(Some(&active)));
    }

    #[test]
    fn f8_and_escape_toggle_and_release_cleanly() {
        let mut app = headless_app();
        let entity = app.world_mut().spawn(Transform::from_xyz(4.0, 1.0, 6.0)).id();
        app.world_mut()
            .resource_mut::<crate::game_ui::SelectedEntity>()
            .entity = Some(entity);

        advance(&mut app, 0.1, &[KeyCode::F8]);
        assert_eq!(app.world().resource::<DirectControlPin>().entity, Some(entity));

        advance(&mut app, 0.1, &[KeyCode::Escape]);
        assert_eq!(app.world().resource::<DirectControlPin>().entity, None);

        advance(&mut app, 0.1, &[KeyCode::F8]);
        assert_eq!(app.world().resource::<DirectControlPin>().entity, Some(entity));

        advance(&mut app, 0.1, &[KeyCode::F8]);
        assert_eq!(app.world().resource::<DirectControlPin>().entity, None);
    }
}
