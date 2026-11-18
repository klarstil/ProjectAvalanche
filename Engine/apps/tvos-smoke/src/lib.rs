// Project Avalanche tvOS smoke app (S1).
// A `staticlib` exporting `avalanche_tvos_main()` that runs a Bevy app showing a
// lit, rotating cube. Used to prove the platform shell: winit, wgpu/Metal, and the
// Bevy render pipeline all work on tvOS.

use bevy::prelude::*;

/// Called from the Objective-C `main.m` on tvOS.
// Project Avalanche patch: the entry point for the tvOS staticlib.
#[unsafe(no_mangle)]
extern "C" fn avalanche_tvos_main() {
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { title: "Project Avalanche tvOS Smoke".into(), ..default() }),
            ..default()
        }))
        .add_systems(Startup, (setup, report_gpu))
        .add_systems(Update, rotate_cube)
        .run();
}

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
