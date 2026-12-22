// Project Avalanche tvOS smoke app (S1).
// A `staticlib` exporting `avalanche_tvos_main()` that runs a Bevy app showing a
// lit, rotating cube. Used to prove the platform shell: winit, wgpu/Metal, and the
// Bevy render pipeline all work on tvOS.

use std::collections::HashMap;
use std::time::Duration;

use bevy::input::gamepad::{GamepadAxis, GamepadButton, GamepadConnection, GamepadConnectionEvent};
use bevy::prelude::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Called from the Objective-C `main.m` on tvOS.
// Project Avalanche patch: the entry point for the tvOS staticlib.
#[unsafe(no_mangle)]
extern "C" fn avalanche_tvos_main() {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { title: "Project Avalanche tvOS Smoke".into(), ..default() }),
            ..default()
        }))
        .init_resource::<LastPad>()
        .add_systems(Startup, (setup, report_gpu, play_tone))
        .add_systems(Update, (rotate_cube, pads))
        .run();
}

/// The app shell's memory-warning hook. The smoke app has no caches to release, so it only logs the callback.
// Project Avalanche patch: the memory-warning export `main.m` calls.
#[unsafe(no_mangle)]
extern "C" fn avalanche_tvos_memory_warning() {
    eprintln!("smoke: memory warning");
}

// Project Avalanche tvOS patch (HDR/EDR and thermal bridge): the shared shell (`hdr.m`, `main.m`) calls these; the
// smoke app has no game shell, so they are no-ops.
#[unsafe(no_mangle)]
extern "C" fn avalanche_tvos_set_edr_headroom(_headroom: f32) {}

#[unsafe(no_mangle)]
extern "C" fn avalanche_tvos_set_display_switching(_switching: i32) {}

#[unsafe(no_mangle)]
extern "C" fn avalanche_tvos_thermal_state_changed(_state: i32) {}

/// Report the GPU adapter name and BC texture support.
fn report_gpu(
    info: Option<Res<bevy::render::renderer::RenderAdapterInfo>>,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
) {
    let (Some(info), Some(device)) = (info, device) else {
        warn!("smoke: no GPU adapter or device in the world at start-up");
        return;
    };
    let f = device.features();
    let yes = |on: bool| if on { "yes" } else { "NO" };
    info!(
        "smoke: GPU {:?} — backend {:?}, {:?}, driver {:?} {:?}; BC textures {}, \
         wireframe {}, clamp-to-border {}, timestamp queries {}; largest 2-D texture {}, \
         {} bind groups",
        info.name,
        info.backend,
        info.device_type,
        info.driver,
        info.driver_info,
        yes(f.contains(bevy::render::render_resource::WgpuFeatures::TEXTURE_COMPRESSION_BC)),
        yes(f.contains(bevy::render::render_resource::WgpuFeatures::POLYGON_MODE_LINE)),
        yes(f.contains(bevy::render::render_resource::WgpuFeatures::ADDRESS_MODE_CLAMP_TO_BORDER)),
        yes(f.contains(bevy::render::render_resource::WgpuFeatures::TIMESTAMP_QUERY)),
        device.limits().max_texture_dimension_2d,
        device.limits().max_bind_groups,
    );
}

/// A marker component for the rotating cube.
#[derive(Component)]
struct SmokeCube;

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    // Spawn a lit, coloured cube using Bevy 0.20 shape primitives.
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::srgb(0.8, 0.3, 0.3), ..default() })),
        SmokeCube,
    ));

    // Spawn a directional light.
    commands.spawn((
        DirectionalLight { illuminance: light_consts::lux::AMBIENT_DAYLIGHT, ..default() },
        Transform::from_xyz(4.0, 8.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    // Spawn a camera.
    commands.spawn((Camera3d::default(), Transform::from_xyz(-3.0, 3.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y)));

    info!("smoke: scene set up (cube, light, camera)");
}

fn rotate_cube(time: Res<Time>, mut query: Query<&mut Transform, With<SmokeCube>>) {
    for mut transform in &mut query {
        transform.rotate_y(time.delta_secs() * 0.8);
        transform.rotate_x(time.delta_secs() * 0.4);
    }
}

/// Plays a 440 Hz tone for two seconds through `cpal::default_host()`.
///
/// The point is the host, not the sound: on tvOS the default host must be CoreAudio's RemoteIO backend, not the
/// `NullHost` cpal would otherwise give an unknown Apple target. The log line names the host, the device and the
/// stream's format; the engineer confirms the tone by ear (the Simulator's video recording has no audio).
fn play_tone() {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        warn!("smoke: no default audio output device on host {:?}", host.id());
        return;
    };
    let name =
        device.description().map_or_else(|e| format!("<description unavailable: {e}>"), |d| d.name().to_string());
    let supported = match device.default_output_config() {
        Ok(config) => config,
        Err(e) => {
            warn!("smoke: no default output config on {name:?}: {e}");
            return;
        }
    };
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    info!(
        "smoke: audio host {:?}, device {name:?}, {format:?}, {} Hz, {} channels",
        host.id(),
        config.sample_rate,
        config.channels
    );
    let built = match format {
        cpal::SampleFormat::F32 => tone_stream::<f32>(&device, &config),
        cpal::SampleFormat::I16 => tone_stream::<i16>(&device, &config),
        cpal::SampleFormat::U16 => tone_stream::<u16>(&device, &config),
        other => {
            warn!("smoke: the device's format {other:?} is not one this tone supports");
            return;
        }
    };
    let stream = match built {
        Ok(stream) => stream,
        Err(e) => {
            warn!("smoke: could not open the audio stream: {e}");
            return;
        }
    };
    if let Err(e) = stream.play() {
        warn!("smoke: could not start the audio stream: {e}");
        return;
    }
    std::thread::sleep(Duration::from_secs(2));
    info!("smoke: the 440 Hz tone played for 2 s");
}

fn tone_stream<T>(device: &cpal::Device, config: &cpal::StreamConfig) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let rate = config.sample_rate as f32;
    let channels = config.channels as usize;
    // Two seconds of frames, then silence until the stream is dropped.
    let mut left = (rate * 2.0) as u64;
    let mut phase = 0.0f32;
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            for frame in data.chunks_mut(channels) {
                let value = if left > 0 {
                    let sample = (phase * std::f32::consts::TAU).sin() * 0.2;
                    phase = (phase + 440.0 / rate).fract();
                    left -= 1;
                    sample
                } else {
                    0.0
                };
                for slot in frame {
                    *slot = T::from_sample(value);
                }
            }
        },
        |err| warn!("smoke: audio stream error: {err}"),
        None,
    )
}

/// The last value of every button and axis, so a change can be logged once.
#[derive(Resource, Default)]
struct LastPad {
    buttons: HashMap<GamepadButton, f32>,
    axes: HashMap<GamepadAxis, f32>,
}

const BUTTONS: [GamepadButton; 19] = [
    GamepadButton::South,
    GamepadButton::East,
    GamepadButton::North,
    GamepadButton::West,
    GamepadButton::C,
    GamepadButton::Z,
    GamepadButton::LeftTrigger,
    GamepadButton::LeftTrigger2,
    GamepadButton::RightTrigger,
    GamepadButton::RightTrigger2,
    GamepadButton::Select,
    GamepadButton::Start,
    GamepadButton::Mode,
    GamepadButton::LeftThumb,
    GamepadButton::RightThumb,
    GamepadButton::DPadUp,
    GamepadButton::DPadDown,
    GamepadButton::DPadLeft,
    GamepadButton::DPadRight,
];

const AXES: [GamepadAxis; 6] = [
    GamepadAxis::LeftStickX,
    GamepadAxis::LeftStickY,
    GamepadAxis::RightStickX,
    GamepadAxis::RightStickY,
    GamepadAxis::LeftZ,
    GamepadAxis::RightZ,
];

/// Moves the cube with the left stick, tints it while A is held, and logs every button and axis change.
fn pads(
    time: Res<Time>,
    pads: Query<&Gamepad>,
    mut cubes: Query<(&mut Transform, &MeshMaterial3d<StandardMaterial>), With<SmokeCube>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut last: ResMut<LastPad>,
    mut connections: MessageReader<GamepadConnectionEvent>,
) {
    for event in connections.read() {
        match &event.connection {
            GamepadConnection::Connected { name, .. } => info!("smoke: gamepad connected: {name}"),
            GamepadConnection::Disconnected => info!("smoke: gamepad disconnected"),
        }
    }
    let Some(pad) = pads.iter().next() else { return };

    for button in BUTTONS {
        let value = pad.get(button).unwrap_or(0.0);
        if last.buttons.insert(button, value) != Some(value) {
            info!("smoke: button {button:?} = {value:.2}");
        }
    }
    for axis in AXES {
        let value = pad.get(axis).unwrap_or(0.0);
        if last.axes.insert(axis, value).is_none_or(|old| (old - value).abs() > 0.01) {
            info!("smoke: axis {axis:?} = {value:.2}");
        }
    }

    let stick = pad.left_stick();
    let tint = pad.pressed(GamepadButton::South);
    for (mut transform, material) in &mut cubes {
        transform.translation.x = (transform.translation.x + stick.x * 3.0 * time.delta_secs()).clamp(-2.5, 2.5);
        transform.translation.y = (transform.translation.y + stick.y * 3.0 * time.delta_secs()).clamp(-1.5, 1.5);
        if let Some(mut material) = materials.get_mut(&material.0) {
            material.base_color = if tint { Color::srgb(0.2, 0.85, 0.3) } else { Color::srgb(0.8, 0.3, 0.3) };
        }
    }
}
