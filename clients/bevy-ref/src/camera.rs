use bevy::input::mouse::{MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::prelude::*;

#[cfg(feature = "egui")]
use crate::settings_ui::{
    ACTION_CAMERA_LOWER, ACTION_CAMERA_MOVE_BACKWARD, ACTION_CAMERA_MOVE_FORWARD,
    ACTION_CAMERA_MOVE_LEFT, ACTION_CAMERA_MOVE_RIGHT, ACTION_CAMERA_ORBIT_LEFT,
    ACTION_CAMERA_ORBIT_RIGHT, ACTION_CAMERA_RAISE, ACTION_CAMERA_RESET, ACTION_CAMERA_ROTATE,
    ACTION_CAMERA_ZOOM_IN, ACTION_CAMERA_ZOOM_OUT, GameSettings, KeyBinding,
};

const PAN_SPEED: f32 = 90.0;
const YAW_SPEED: f32 = 1.5;
const PITCH_SPEED: f32 = 1.2;
const ORBIT_SENSITIVITY: f32 = 0.003;
const GRAB_PAN_SENSITIVITY: f32 = 0.002;
const SCROLL_DISTANCE_PER_LINE: f32 = 15.0;
const MIN_ORBIT_DISTANCE: f32 = 4.0;
const MAX_ORBIT_DISTANCE: f32 = 800.0;
/// Steepest top-down camera pitch (-85 degrees: eye high above target).
pub const MIN_PITCH: f32 = -85.0 * std::f32::consts::PI / 180.0;
/// Shallowest near-horizon grazing pitch (-12 degrees: keeps camera above ground).
pub const MAX_PITCH: f32 = -12.0 * std::f32::consts::PI / 180.0;

#[derive(Resource, Clone, Copy)]
pub struct CameraRig {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl Default for CameraRig {
    fn default() -> Self {
        let centre_h = crate::terrain::terrain_height(
            crate::terrain::WORLD_SIZE * 0.5,
            crate::terrain::WORLD_SIZE * 0.5,
        )
        .max(crate::terrain::WATER_LEVEL);
        Self {
            // Map is centred on the origin (terrain/water span roughly
            // -WORLD_SIZE/2..WORLD_SIZE/2); anchor target on the surface so
            // the camera never starts underwater or underground.
            target: Vec3::new(0.0, centre_h + 4.0, 0.0),
            yaw: -0.12,
            pitch: -0.72,
            distance: 170.0,
        }
    }
}

/// Ground-plane `(forward, right)` unit basis vectors for a camera at `yaw`.
///
/// Matches [`update_camera`], where the view vector is
/// `(sin(yaw) * cos(pitch), sin(pitch), cos(yaw) * cos(pitch))` with `cos(pitch) > 0`:
/// - `forward` points into the screen (away from the camera eye on XZ).
/// - `right = forward.cross(Vec3::Y)` points to screen right in Bevy's right-handed world.
#[must_use]
pub fn ground_basis(yaw: f32) -> (Vec3, Vec3) {
    let forward = Vec3::new(yaw.sin(), 0.0, yaw.cos()).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    (forward, right)
}

#[cfg(feature = "egui")]
fn egui_capture_state(egui_contexts: &mut Query<&mut bevy_egui::EguiContext>) -> (bool, bool) {
    let mut wants_pointer = false;
    let mut wants_keyboard = false;
    for mut egui_ctx in egui_contexts.iter_mut() {
        let ctx = egui_ctx.get_mut();
        wants_pointer |= ctx.wants_pointer_input() || ctx.is_pointer_over_area();
        wants_keyboard |= ctx.wants_keyboard_input();
    }
    (wants_pointer, wants_keyboard)
}

/// Pure orbit-gesture policy shared by camera shells.
///
/// World camera orbit is a Right-drag or Alt+Left / Alt+Middle drag. A plain
/// left click always belongs to tools (select, spawn, terraform, paint), so it
/// must never be consumed as camera motion. `rotate_binding` is the configured
/// Rotate Camera binding; non-left bindings are honoured as-is (including Key).
#[cfg(feature = "egui")]
#[must_use]
pub fn orbit_gesture(
    rotate_binding: KeyBinding,
    keys: &ButtonInput<KeyCode>,
    mouse: &ButtonInput<MouseButton>,
) -> bool {
    match rotate_binding {
        KeyBinding::Mouse(MouseButton::Left) => {
            let alt = keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight);
            alt
                && (mouse.pressed(MouseButton::Left) || mouse.pressed(MouseButton::Middle))
        }
        other => other.is_pressed(keys, mouse),
    }
}

#[cfg(feature = "egui")]
pub fn camera_input(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mouse_motion: MessageReader<MouseMotion>,
    mut mouse_wheel: MessageReader<MouseWheel>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    settings: Option<Res<GameSettings>>,
    mut egui_contexts: Query<&mut bevy_egui::EguiContext>,
    mut rig: ResMut<CameraRig>,
    over_ui: Res<crate::spawn_tools::PointerOverUi>,
) {
    let (ui_wants_pointer, ui_wants_keyboard) = egui_capture_state(&mut egui_contexts);
    let binding_pressed = |action: &str, fallback: KeyCode| -> bool {
        settings
            .as_ref()
            .and_then(|s| s.key_for(action))
            .unwrap_or(KeyBinding::Key(fallback))
            .is_pressed(&keys, &mouse_buttons)
    };
    let binding_just_pressed = |action: &str, fallback: KeyCode| -> bool {
        let binding = settings
            .as_ref()
            .and_then(|s| s.key_for(action))
            .unwrap_or(KeyBinding::Key(fallback));
        // Mouse-bound actions must respect egui pointer capture; keyboard-bound
        // actions stay available while the pointer is over UI.
        if matches!(binding, KeyBinding::Mouse(_)) && ui_wants_pointer {
            return false;
        }
        binding.is_just_pressed(&keys, &mouse_buttons)
    };
    let bindings = CameraBindingQueries {
        move_forward: binding_pressed(ACTION_CAMERA_MOVE_FORWARD, KeyCode::KeyW),
        move_backward: binding_pressed(ACTION_CAMERA_MOVE_BACKWARD, KeyCode::KeyS),
        move_right: binding_pressed(ACTION_CAMERA_MOVE_RIGHT, KeyCode::KeyD),
        move_left: binding_pressed(ACTION_CAMERA_MOVE_LEFT, KeyCode::KeyA),
        raise: binding_pressed(ACTION_CAMERA_RAISE, KeyCode::KeyR),
        lower: binding_pressed(ACTION_CAMERA_LOWER, KeyCode::KeyF),
        orbit_left: binding_pressed(ACTION_CAMERA_ORBIT_LEFT, KeyCode::KeyQ),
        orbit_right: binding_pressed(ACTION_CAMERA_ORBIT_RIGHT, KeyCode::KeyE),
        rotate: orbit_gesture(
            settings
                .as_ref()
                .and_then(|s| s.key_for(ACTION_CAMERA_ROTATE))
                .unwrap_or(KeyBinding::Mouse(MouseButton::Right)),
            &keys,
            &mouse_buttons,
        ),
        zoom_in: binding_just_pressed(ACTION_CAMERA_ZOOM_IN, KeyCode::Equal),
        zoom_out: binding_just_pressed(ACTION_CAMERA_ZOOM_OUT, KeyCode::Minus),
        reset: binding_just_pressed(ACTION_CAMERA_RESET, KeyCode::Home),
    };
    let alt_held = keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight);
    let orbit_owned = bindings.rotate
        || (alt_held
            && (mouse_buttons.pressed(MouseButton::Left)
                || mouse_buttons.pressed(MouseButton::Middle)));
    set_camera_gesture_owned(!ui_wants_pointer && !over_ui.0 && orbit_owned);
    apply_camera_input(
        time.delta_secs(),
        &keys,
        &mut mouse_motion,
        &mut mouse_wheel,
        &mouse_buttons,
        &bindings,
        ui_wants_pointer,
        ui_wants_keyboard,
        &mut rig,
    );
}

#[cfg(not(feature = "egui"))]
pub fn camera_input(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mouse_motion: MessageReader<MouseMotion>,
    mut mouse_wheel: MessageReader<MouseWheel>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut rig: ResMut<CameraRig>,
) {
    let bindings = CameraBindingQueries {
        move_forward: keys.pressed(KeyCode::KeyW),
        move_backward: keys.pressed(KeyCode::KeyS),
        move_right: keys.pressed(KeyCode::KeyD),
        move_left: keys.pressed(KeyCode::KeyA),
        raise: keys.pressed(KeyCode::KeyR),
        lower: keys.pressed(KeyCode::KeyF),
        orbit_left: keys.pressed(KeyCode::KeyQ),
        orbit_right: keys.pressed(KeyCode::KeyE),
        rotate: mouse_buttons.pressed(MouseButton::Right),
        zoom_in: keys.just_pressed(KeyCode::NumpadAdd),
        zoom_out: keys.just_pressed(KeyCode::Minus),
        reset: keys.just_pressed(KeyCode::Home),
    };
    let alt_held = keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight);
    set_camera_gesture_owned(
        bindings.rotate
            || (alt_held
                && (mouse_buttons.pressed(MouseButton::Left)
                    || mouse_buttons.pressed(MouseButton::Middle))),
    );
    apply_camera_input(
        time.delta_secs(),
        &keys,
        &mut mouse_motion,
        &mut mouse_wheel,
        &mouse_buttons,
        &bindings,
        false,
        false,
        &mut rig,
    );
}

struct CameraBindingQueries {
    move_forward: bool,
    move_backward: bool,
    move_right: bool,
    move_left: bool,
    raise: bool,
    lower: bool,
    orbit_left: bool,
    orbit_right: bool,
    rotate: bool,
    zoom_in: bool,
    zoom_out: bool,
    reset: bool,
}

#[allow(clippy::too_many_arguments)]
fn apply_camera_input(
    dt: f32,
    keys: &ButtonInput<KeyCode>,
    mouse_motion: &mut MessageReader<MouseMotion>,
    mouse_wheel: &mut MessageReader<MouseWheel>,
    mouse_buttons: &ButtonInput<MouseButton>,
    bindings: &CameraBindingQueries,
    ui_wants_pointer: bool,
    ui_wants_keyboard: bool,
    rig: &mut CameraRig,
) {
    let shift_held = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    let alt_held = keys.pressed(KeyCode::AltLeft) || keys.pressed(KeyCode::AltRight);

    if !ui_wants_keyboard {
        let (forward_flat, right_flat) = ground_basis(rig.yaw);
        let mut move_dir = Vec3::ZERO;

        if bindings.move_forward || (!shift_held && keys.pressed(KeyCode::ArrowUp)) {
            move_dir += forward_flat;
        }
        if bindings.move_backward || (!shift_held && keys.pressed(KeyCode::ArrowDown)) {
            move_dir -= forward_flat;
        }
        if bindings.move_right || (!shift_held && keys.pressed(KeyCode::ArrowRight)) {
            move_dir += right_flat;
        }
        if bindings.move_left || (!shift_held && keys.pressed(KeyCode::ArrowLeft)) {
            move_dir -= right_flat;
        }
        if bindings.raise {
            move_dir += Vec3::Y;
        }
        if bindings.lower {
            move_dir -= Vec3::Y;
        }
        if move_dir.length_squared() > 0.0 {
            rig.target += move_dir.normalize() * PAN_SPEED * dt;
        }

        if bindings.orbit_left || (shift_held && keys.pressed(KeyCode::ArrowLeft)) {
            rig.yaw += YAW_SPEED * dt;
        }
        if bindings.orbit_right || (shift_held && keys.pressed(KeyCode::ArrowRight)) {
            rig.yaw -= YAW_SPEED * dt;
        }

        // PageUp / Shift+Up tilts shallower toward the horizon;
        // PageDown / Shift+Down tilts steeper toward top-down.
        if keys.pressed(KeyCode::PageUp) || (shift_held && keys.pressed(KeyCode::ArrowUp)) {
            rig.pitch = (rig.pitch + PITCH_SPEED * dt).clamp(MIN_PITCH, MAX_PITCH);
        }
        if keys.pressed(KeyCode::PageDown) || (shift_held && keys.pressed(KeyCode::ArrowDown)) {
            rig.pitch = (rig.pitch - PITCH_SPEED * dt).clamp(MIN_PITCH, MAX_PITCH);
        }

        if bindings.zoom_in || keys.just_pressed(KeyCode::NumpadAdd) {
            rig.distance = (rig.distance - SCROLL_DISTANCE_PER_LINE)
                .clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
        }
        if bindings.zoom_out || keys.just_pressed(KeyCode::NumpadSubtract) {
            rig.distance = (rig.distance + SCROLL_DISTANCE_PER_LINE)
                .clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
        }

        // One-shot reset: snap rig back to the framed-default target, distance,
        // and neutral pitch/yaw.
        if bindings.reset {
            let defaults = CameraRig::default();
            rig.target = defaults.target;
            rig.yaw = defaults.yaw;
            rig.pitch = defaults.pitch;
            rig.distance = defaults.distance;
        }
    }

    if ui_wants_pointer {
        mouse_motion.clear();
        mouse_wheel.clear();
        return;
    }

    let orbit_pressed = bindings.rotate
        || (alt_held
            && (mouse_buttons.pressed(MouseButton::Left)
                || mouse_buttons.pressed(MouseButton::Middle)));
    let grab_pan_pressed = !orbit_pressed && mouse_buttons.pressed(MouseButton::Middle);

    if orbit_pressed {
        let delta = mouse_motion
            .read()
            .fold(Vec2::ZERO, |acc, ev| acc + ev.delta);
        // Dragging right (delta.x > 0) turns camera right (yaw -= dx).
        // Dragging down (delta.y > 0) tilts steeper top-down (pitch -= dy);
        // dragging up (delta.y < 0) tilts shallower toward the horizon.
        rig.yaw -= delta.x * ORBIT_SENSITIVITY;
        rig.pitch = (rig.pitch - delta.y * ORBIT_SENSITIVITY).clamp(MIN_PITCH, MAX_PITCH);
    } else if grab_pan_pressed {
        let delta = mouse_motion
            .read()
            .fold(Vec2::ZERO, |acc, ev| acc + ev.delta);
        let (forward_flat, right_flat) = ground_basis(rig.yaw);
        let pan_scale = rig.distance * GRAB_PAN_SENSITIVITY;
        // Grab-pan: dragging cursor right pulls world right (focus moves left);
        // dragging cursor down pulls world down (focus moves forward/up-screen).
        rig.target += (-right_flat * delta.x + forward_flat * delta.y) * pan_scale;
    } else {
        mouse_motion.clear();
    }

    for event in mouse_wheel.read() {
        let scroll = match event.unit {
            MouseScrollUnit::Line => event.y,
            MouseScrollUnit::Pixel => event.y * 0.05,
        };
        // Scrolling up (delta.y > 0) zooms IN (decreases distance);
        // scrolling down (delta.y < 0) zooms OUT (increases distance).
        rig.distance = (rig.distance - scroll * SCROLL_DISTANCE_PER_LINE)
            .clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
    }
}

/// Shared input ownership flag for pointer-driven camera gestures.
/// Editing tools check this before handling a left-drag so orbiting never paints.
static CAMERA_GESTURE_OWNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// True while a pointer-driven camera orbit owns the left/middle drag.
#[must_use]
pub fn camera_gesture_owned() -> bool {
    CAMERA_GESTURE_OWNED.load(std::sync::atomic::Ordering::Acquire)
}

#[doc(hidden)]
pub fn set_camera_gesture_owned(value: bool) {
    CAMERA_GESTURE_OWNED.store(value, std::sync::atomic::Ordering::Release);
}

/// Compute the world-space `Transform` for `rig`, clamping the eye above the
/// terrain/water surface so the camera is never underground or upside-down.
#[must_use]
pub fn camera_transform_for_rig(rig: &CameraRig) -> Transform {
    let pitch = rig.pitch.clamp(MIN_PITCH, MAX_PITCH);
    let dir = Vec3::new(
        rig.yaw.sin() * pitch.cos(),
        pitch.sin(),
        rig.yaw.cos() * pitch.cos(),
    );
    let mut eye = rig.target - dir * rig.distance;
    let half = crate::terrain::WORLD_SIZE * 0.5;
    let ground_y = crate::terrain::terrain_surface_y(eye.x + half, eye.z + half)
        .max(crate::terrain::WATER_LEVEL);
    if eye.y < ground_y + 2.5 {
        eye.y = ground_y + 2.5;
    }
    Transform::from_translation(eye).looking_at(rig.target, Vec3::Y)
}

pub fn update_camera(
    mut query: Query<&mut Transform, (With<Camera3d>, Without<crate::minimap::MinimapCamera>)>,
    rig: Res<CameraRig>,
) {
    let target_transform = camera_transform_for_rig(&rig);
    for mut transform in &mut query {
        *transform = target_transform;
    }
}

#[cfg(all(test, feature = "bevy"))]
mod tests {
    use super::*;
    use bevy::ecs::message::Messages;
    use bevy::input::mouse::MouseWheel;
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    use std::time::Duration;

    fn camera_input_app() -> App {
        let mut app = App::new();
        app.insert_resource(ButtonInput::<KeyCode>::default());
        app.insert_resource(ButtonInput::<MouseButton>::default());
        app.insert_resource(Time::<()>::default());
        app.insert_resource(CameraRig::default());
        app.init_resource::<crate::spawn_tools::PointerOverUi>();
        app.add_message::<MouseMotion>();
        app.add_message::<MouseWheel>();
        #[cfg(feature = "egui")]
        app.insert_resource(crate::settings_ui::GameSettings::default());
        app.add_systems(Update, (camera_input, update_camera).chain());
        app
    }

    fn spawn_camera(app: &mut App) -> Entity {
        app.world_mut().spawn(Camera3d::default()).id()
    }

    fn cam_ground_axes(app: &App, cam: Entity) -> (Vec3, Vec3) {
        let tf = app.world().get::<Transform>(cam).unwrap();
        let fwd = Vec3::new(tf.forward().x, 0.0, tf.forward().z).normalize();
        let right = Vec3::new(tf.right().x, 0.0, tf.right().z).normalize();
        (fwd, right)
    }

    fn step_keys(app: &mut App, yaw: f32, dt: f32, pressed: &[KeyCode]) -> Vec3 {
        {
            let mut rig = app.world_mut().resource_mut::<CameraRig>();
            *rig = CameraRig {
                yaw,
                ..CameraRig::default()
            };
        }
        app.update();
        let start = app.world().resource::<CameraRig>().target;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.reset_all();
            for &key in pressed {
                keys.press(key);
            }
        }
        app.update();
        app.world().resource::<CameraRig>().target - start
    }

    #[test]
    fn wasd_and_arrows_follow_camera_transform_basis_across_yaws() {
        let yaws = [0.0, FRAC_PI_2, PI, -FRAC_PI_4];
        let dt = 0.5;

        for &yaw in &yaws {
            let mut app = camera_input_app();
            let cam = spawn_camera(&mut app);

            let delta_w = step_keys(&mut app, yaw, dt, &[KeyCode::KeyW]);
            let (cam_fwd, cam_right) = cam_ground_axes(&app, cam);
            let dir_w = delta_w.normalize();
            assert!(
                dir_w.dot(cam_fwd) > 0.99 && dir_w.dot(cam_right).abs() < 1e-4,
                "W must move along camera ground forward at yaw={yaw}: delta={delta_w:?}, fwd={cam_fwd:?}"
            );

            let delta_up = step_keys(&mut app, yaw, dt, &[KeyCode::ArrowUp]);
            assert!(
                delta_up.normalize().dot(cam_fwd) > 0.99,
                "ArrowUp must move along camera ground forward at yaw={yaw}"
            );

            let delta_s = step_keys(&mut app, yaw, dt, &[KeyCode::KeyS]);
            assert!(
                delta_s.normalize().dot(cam_fwd) < -0.99,
                "S must move backward along -camera_forward at yaw={yaw}"
            );

            let delta_down = step_keys(&mut app, yaw, dt, &[KeyCode::ArrowDown]);
            assert!(
                delta_down.normalize().dot(cam_fwd) < -0.99,
                "ArrowDown must move backward at yaw={yaw}"
            );

            let delta_d = step_keys(&mut app, yaw, dt, &[KeyCode::KeyD]);
            let dir_d = delta_d.normalize();
            assert!(
                dir_d.dot(cam_right) > 0.99 && dir_d.dot(cam_fwd).abs() < 1e-4,
                "D must strafe along camera ground right at yaw={yaw}: delta={delta_d:?}, right={cam_right:?}"
            );

            let delta_right = step_keys(&mut app, yaw, dt, &[KeyCode::ArrowRight]);
            assert!(
                delta_right.normalize().dot(cam_right) > 0.99,
                "ArrowRight must strafe right at yaw={yaw}"
            );

            let delta_a = step_keys(&mut app, yaw, dt, &[KeyCode::KeyA]);
            assert!(
                delta_a.normalize().dot(cam_right) < -0.99,
                "A must strafe left along -camera_right at yaw={yaw}"
            );

            let delta_left = step_keys(&mut app, yaw, dt, &[KeyCode::ArrowLeft]);
            assert!(
                delta_left.normalize().dot(cam_right) < -0.99,
                "ArrowLeft must strafe left at yaw={yaw}"
            );
        }
    }

    #[test]
    fn scroll_up_zooms_in_and_scroll_down_zooms_out() {
        let mut app = camera_input_app();
        {
            let mut wheel = app.world_mut().resource_mut::<Messages<MouseWheel>>();
            wheel.write(MouseWheel {
                unit: MouseScrollUnit::Line,
                x: 0.0,
                y: 2.0,
                window: Entity::from_raw_u32(0).unwrap(),
            });
        }
        app.update();
        assert_eq!(
            app.world().resource::<CameraRig>().distance,
            140.0,
            "positive scroll (up) must decrease distance (zoom in)"
        );

        {
            let mut wheel = app.world_mut().resource_mut::<Messages<MouseWheel>>();
            wheel.write(MouseWheel {
                unit: MouseScrollUnit::Line,
                x: 0.0,
                y: -3.0,
                window: Entity::from_raw_u32(0).unwrap(),
            });
        }
        app.update();
        assert_eq!(
            app.world().resource::<CameraRig>().distance,
            185.0,
            "negative scroll (down) must increase distance (zoom out)"
        );

        // Keyboard zoom = / -
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear();
            keys.press(KeyCode::NumpadAdd);
        }
        app.update();
        assert_eq!(app.world().resource::<CameraRig>().distance, 170.0);

        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear();
            keys.press(KeyCode::Minus);
        }
        app.update();
        assert_eq!(app.world().resource::<CameraRig>().distance, 185.0);
    }

    #[test]
    fn mouse_orbit_adjusts_yaw_and_pitch_and_clamps_safely() {
        let base = CameraRig::default();
        let mut app = camera_input_app();
        let cam = spawn_camera(&mut app);

        {
            let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            buttons.press(MouseButton::Right);
        }
        {
            let mut motion = app.world_mut().resource_mut::<Messages<MouseMotion>>();
            motion.write(MouseMotion {
                delta: Vec2::new(100.0, 50.0),
            });
        }
        app.update();
        let rig = *app.world().resource::<CameraRig>();
        assert!((rig.yaw - (base.yaw - 100.0 * ORBIT_SENSITIVITY)).abs() < 1e-5);
        assert!((rig.pitch - (base.pitch - 50.0 * ORBIT_SENSITIVITY)).abs() < 1e-5);

        // Alt + Left-drag also orbits and clamps pitch within [MIN_PITCH, MAX_PITCH].
        {
            let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            buttons.clear();
            buttons.press(MouseButton::Left);
        }
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::AltLeft);
        }
        {
            let mut motion = app.world_mut().resource_mut::<Messages<MouseMotion>>();
            motion.write(MouseMotion {
                delta: Vec2::new(0.0, -5000.0),
            });
        }
        app.update();
        let rig_high = *app.world().resource::<CameraRig>();
        assert_eq!(rig_high.pitch, MAX_PITCH);
        let cam_tf = app.world().get::<Transform>(cam).unwrap();
        assert!(
            cam_tf.translation.y > rig_high.target.y,
            "camera must stay above target at shallowest pitch"
        );

        {
            let mut motion = app.world_mut().resource_mut::<Messages<MouseMotion>>();
            motion.write(MouseMotion {
                delta: Vec2::new(0.0, 5000.0),
            });
        }
        app.update();
        let rig_low = *app.world().resource::<CameraRig>();
        assert_eq!(rig_low.pitch, MIN_PITCH);
        let cam_tf_low = app.world().get::<Transform>(cam).unwrap();
        assert!(
            cam_tf_low.translation.y > rig_low.target.y,
            "camera must stay above target at steepest top-down pitch"
        );
    }

    #[test]
    fn middle_drag_grab_pans_in_cursor_direction() {
        let mut app = camera_input_app();
        let cam = spawn_camera(&mut app);
        app.update();
        let (cam_fwd, cam_right) = cam_ground_axes(&app, cam);
        let start = app.world().resource::<CameraRig>().target;

        {
            let mut buttons = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            buttons.press(MouseButton::Middle);
        }
        {
            let mut motion = app.world_mut().resource_mut::<Messages<MouseMotion>>();
            motion.write(MouseMotion {
                delta: Vec2::new(40.0, 0.0),
            });
        }
        app.update();
        let delta_right = app.world().resource::<CameraRig>().target - start;
        assert!(
            delta_right.normalize().dot(cam_right) < -0.99,
            "dragging cursor right must pull world right (move focus left)"
        );

        let mid = app.world().resource::<CameraRig>().target;
        {
            let mut motion = app.world_mut().resource_mut::<Messages<MouseMotion>>();
            motion.write(MouseMotion {
                delta: Vec2::new(0.0, 40.0),
            });
        }
        app.update();
        let delta_down = app.world().resource::<CameraRig>().target - mid;
        assert!(
            delta_down.normalize().dot(cam_fwd) > 0.99,
            "dragging cursor down must pull world down (move focus forward)"
        );
    }

    #[test]
    fn keyboard_yaw_pitch_and_raise_update_deterministically() {
        let base = CameraRig::default();
        let dt = 0.5;

        let mut app = camera_input_app();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::KeyQ);
        }
        app.update();
        assert!(
            (app.world().resource::<CameraRig>().yaw - (base.yaw + YAW_SPEED * dt)).abs() < 1e-4
        );

        let mut app = camera_input_app();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::KeyE);
        }
        app.update();
        assert!(
            (app.world().resource::<CameraRig>().yaw - (base.yaw - YAW_SPEED * dt)).abs() < 1e-4
        );

        let mut app = camera_input_app();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::PageUp);
        }
        app.update();
        assert!(
            (app.world().resource::<CameraRig>().pitch
                - (base.pitch + PITCH_SPEED * dt).clamp(MIN_PITCH, MAX_PITCH))
            .abs()
                < 1e-4
        );

        let mut app = camera_input_app();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::ShiftLeft);
            keys.press(KeyCode::ArrowDown);
        }
        app.update();
        assert!(
            (app.world().resource::<CameraRig>().pitch - (base.pitch - PITCH_SPEED * dt)).abs()
                < 1e-4
        );

        let mut app = camera_input_app();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::KeyR);
        }
        app.update();
        assert!(
            (app.world().resource::<CameraRig>().target.y - (base.target.y + PAN_SPEED * dt)).abs()
                < 1e-3
        );
    }

    /// Zoom keys and wheel clamp to the orbit distance limits.
    #[test]
    fn zoom_clamps_to_orbit_limits() {
        let mut app = camera_input_app();
        app.world_mut().resource_mut::<CameraRig>().distance = MIN_ORBIT_DISTANCE;
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.reset_all();
            keys.press(KeyCode::NumpadAdd);
        }
        app.update();
        assert_eq!(
            app.world().resource::<CameraRig>().distance,
            MIN_ORBIT_DISTANCE
        );

        app.world_mut().resource_mut::<CameraRig>().distance = MAX_ORBIT_DISTANCE;
        {
            let mut wheel = app.world_mut().resource_mut::<Messages<MouseWheel>>();
            wheel.write(MouseWheel {
                unit: MouseScrollUnit::Line,
                x: 0.0,
                y: -50.0,
                window: Entity::from_raw_u32(0).unwrap(),
            });
        }
        app.update();
        assert_eq!(
            app.world().resource::<CameraRig>().distance,
            MAX_ORBIT_DISTANCE
        );
    }

    /// Reset (Home key) restores the rig to CameraRig::default() in one shot.
    /// The player pans around freely, hits Home, and the camera snaps back to
    /// the framed-default target / yaw / pitch / distance.
    #[test]
    fn home_resets_rig_to_default() {
        let defaults = CameraRig::default();
        let mut app = camera_input_app();
        // Seed the rig with non-default values (player has panned, orbited,
        // and zoomed).
        {
            let mut rig = app.world_mut().resource_mut::<CameraRig>();
            rig.target = Vec3::new(200.0, 80.0, -150.0);
            rig.yaw = 1.2;
            rig.pitch = -0.35;
            rig.distance = 480.0;
        }
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear();
            keys.press(KeyCode::Home);
        }
        app.update();
        let rig = app.world().resource::<CameraRig>();
        assert_eq!(rig.target, defaults.target);
        assert_eq!(rig.yaw, defaults.yaw);
        assert_eq!(rig.pitch, defaults.pitch);
        assert_eq!(rig.distance, defaults.distance);
    }

    /// Pressing a non-reset key (e.g. W) without pressing Home does not
    /// trigger the reset. This guards against accidental widening of the
    /// reset trigger condition in future edits.
    #[test]
    fn non_reset_key_press_does_not_trigger_reset() {
        let mut app = camera_input_app();
        let initial = {
            let mut rig = app.world_mut().resource_mut::<CameraRig>();
            rig.target = Vec3::new(75.0, 25.0, 40.0);
            rig.yaw = 0.3;
            rig.distance = 250.0;
            rig.target
        };
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear();
            keys.press(KeyCode::KeyW);
        }
        app.update();
        let rig = app.world().resource::<CameraRig>();
        // Target should be unchanged (or moved by WASD panning, but not reset
        // to defaults). Without dt advancement the WASD pan won't move it,
        // so the target stays put.
        assert_eq!(
            rig.target.x, initial.x,
            "W press alone must not trigger camera reset"
        );
        assert_eq!(rig.yaw, 0.3, "yaw must not change from a W press alone");
        assert_eq!(
            rig.distance, 250.0,
            "distance must not change from a W press alone"
        );
    }

    #[test]
    fn default_camera_is_above_terrain_and_upright() {
        let rig = CameraRig::default();
        let transform = camera_transform_for_rig(&rig);
        let half = crate::terrain::WORLD_SIZE * 0.5;
        let terrain_h = crate::terrain::terrain_surface_y(
            transform.translation.x + half,
            transform.translation.z + half,
        );
        assert!(
            transform.translation.y > terrain_h + 2.0,
            "camera must start above terrain + 2.0m: eye.y={} terrain_h={}",
            transform.translation.y,
            terrain_h
        );
        assert!(
            transform.local_y().y > 0.0,
            "camera must be upright (local_y.y > 0.0), got {:?}",
            transform.local_y()
        );
    }

    #[cfg(feature = "egui")]
    #[test]
    fn orbit_gesture_rejects_plain_left_even_when_bound_to_rotate() {
        let mut app = App::new();
        app.insert_resource(ButtonInput::<KeyCode>::default());
        app.insert_resource(ButtonInput::<MouseButton>::default());
        {
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.press(MouseButton::Left);
        }
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let mouse = app.world().resource::<ButtonInput<MouseButton>>();
        assert!(!orbit_gesture(
            KeyBinding::Mouse(MouseButton::Left),
            keys,
            mouse,
        ));
    }

    #[cfg(feature = "egui")]
    #[test]
    fn orbit_gesture_allows_rotate_binding_other_than_left() {
        let mut app = App::new();
        app.insert_resource(ButtonInput::<KeyCode>::default());
        app.insert_resource(ButtonInput::<MouseButton>::default());
        {
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.press(MouseButton::Right);
        }
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let mouse = app.world().resource::<ButtonInput<MouseButton>>();
        assert!(orbit_gesture(
            KeyBinding::Mouse(MouseButton::Right),
            keys,
            mouse,
        ));
    }

    #[cfg(feature = "egui")]
    #[test]
    fn library_orbit_gesture_rejects_persisted_left_rotate_on_plain_left() {
        use crate::settings_ui::{GameSettings, Keybind, ACTION_CAMERA_ROTATE};

        // Build the exact binding resolution the library camera_input uses:
        // persisted setting first, right-mouse fallback otherwise.
        let mut settings = GameSettings::default();
        settings.keybinds.push(Keybind {
            action: ACTION_CAMERA_ROTATE.to_owned(),
            binding: KeyBinding::Mouse(MouseButton::Left),
        });
        let binding = settings
            .key_for(ACTION_CAMERA_ROTATE)
            .unwrap_or(KeyBinding::Mouse(MouseButton::Right));

        // No Alt held, plain left press: the library rotate query must stay
        // disarmed even though the persisted Rotate binding is left mouse.
        let mut mouse = ButtonInput::<MouseButton>::default();
        mouse.press(MouseButton::Left);
        let keys = ButtonInput::<KeyCode>::default();
        assert!(
            !orbit_gesture(binding, &keys, &mouse),
            "library camera_input must not orbit on a plain left press"
        );
    }

    #[cfg(feature = "egui")]
    #[test]
    fn orbit_gesture_allows_alt_left_even_when_rotate_bound_to_left() {
        let mut app = App::new();
        app.insert_resource(ButtonInput::<KeyCode>::default());
        app.insert_resource(ButtonInput::<MouseButton>::default());
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::AltLeft);
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.press(MouseButton::Left);
        }
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let mouse = app.world().resource::<ButtonInput<MouseButton>>();
        assert!(orbit_gesture(
            KeyBinding::Mouse(MouseButton::Left),
            keys,
            mouse,
        ));
    }
}
