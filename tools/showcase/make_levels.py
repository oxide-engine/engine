"""Writes the levels and materials of the Showcase template.

usage: python make_levels.py <template folder>
Axes: X forward, Y right, Z up (docs/axes.md).
"""
import math
import random
import sys
from pathlib import Path

import numpy as np

UP = np.array([0.0, 0.0, 1.0])


def quat_from_matrix(m):
    t = m[0, 0] + m[1, 1] + m[2, 2]
    if t > 0:
        s = math.sqrt(t + 1.0) * 2
        w, x, y, z = 0.25 * s, (m[2, 1] - m[1, 2]) / s, (m[0, 2] - m[2, 0]) / s, (m[1, 0] - m[0, 1]) / s
    elif m[0, 0] > m[1, 1] and m[0, 0] > m[2, 2]:
        s = math.sqrt(1.0 + m[0, 0] - m[1, 1] - m[2, 2]) * 2
        w, x, y, z = (m[2, 1] - m[1, 2]) / s, 0.25 * s, (m[0, 1] + m[1, 0]) / s, (m[0, 2] + m[2, 0]) / s
    elif m[1, 1] > m[2, 2]:
        s = math.sqrt(1.0 + m[1, 1] - m[0, 0] - m[2, 2]) * 2
        w, x, y, z = (m[0, 2] - m[2, 0]) / s, (m[0, 1] + m[1, 0]) / s, 0.25 * s, (m[1, 2] + m[2, 1]) / s
    else:
        s = math.sqrt(1.0 + m[2, 2] - m[0, 0] - m[1, 1]) * 2
        w, x, y, z = (m[1, 0] - m[0, 1]) / s, (m[0, 2] + m[2, 0]) / s, (m[1, 2] + m[2, 1]) / s, 0.25 * s
    return (x, y, z, w)


def looking_at(eye, target):
    """Bevy's Transform::looking_at(target, UP): local -Z towards the target, +Y up."""
    back = np.array(eye, float) - np.array(target, float)
    back /= np.linalg.norm(back)
    right = np.cross(UP, back)
    right /= np.linalg.norm(right)
    up = np.cross(back, right)
    return quat_from_matrix(np.column_stack([right, up, back]))


def about_z(degrees, tilt_x=0.0, tilt_y=0.0):
    def q_axis(axis, a):
        s = math.sin(a / 2)
        return np.array([axis[0] * s, axis[1] * s, axis[2] * s, math.cos(a / 2)])

    def mul(a, b):
        x1, y1, z1, w1 = a
        x2, y2, z2, w2 = b
        return np.array([w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2, w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
                         w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2, w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2])

    q = mul(q_axis((0, 0, 1), math.radians(degrees)),
            mul(q_axis((1, 0, 0), math.radians(tilt_x)), q_axis((0, 1, 0), math.radians(tilt_y))))
    return tuple(q)


def f(x):
    return f"{round(float(x), 6)}"


def v3(v):
    return f"({f(v[0])}, {f(v[1])}, {f(v[2])})"


class Level:
    def __init__(self):
        self.entities = []

    def add(self, name, translation=(0, 0, 0), rotation=(0, 0, 0, 1), scale=(1, 1, 1), **parts):
        comps = {
            '"bevy_camera::visibility::Visibility"': "Inherited",
            '"bevy_ecs::name::Name"': f'"{name}"',
            '"bevy_transform::components::transform::Transform"':
                f"(\n          translation: {v3(translation)},\n"
                f"          rotation: ({f(rotation[0])}, {f(rotation[1])}, {f(rotation[2])}, {f(rotation[3])}),\n"
                f"          scale: {v3(scale)},\n        )",
        }
        for key, value in parts.items():
            comps[key] = value
        self.entities.append(comps)

    def write(self, path):
        out = ["(", "  resources: {},", "  entities: {"]
        for i, comps in enumerate(self.entities):
            out.append(f"    {4294966000 + i}: (")
            out.append("      components: {")
            for key in sorted(comps):
                out.append(f"        {key}: {comps[key]},")
            out.append("      },")
            out.append("    ),")
        out += ["  },", ")", ""]
        Path(path).write_text("\n".join(out), encoding="utf-8", newline="\n")


def cuboid(size):
    return {'"oxide_runtime::primitives::Shape"': f"Cuboid(\n          size: {v3(size)},\n        )"}


def sphere(radius):
    return {'"oxide_runtime::primitives::Shape"': f"Sphere(\n          radius: {f(radius)},\n        )"}


def plane(size):
    return {'"oxide_runtime::primitives::Shape"': f"Plane(\n          size: ({f(size)}, {f(size)}),\n        )"}


def color(rgb):
    r, g, b = rgb
    return {'"oxide_runtime::primitives::BaseColor"':
            f"(Srgba((\n          red: {f(r)},\n          green: {f(g)},\n          blue: {f(b)},\n          alpha: 1.0,\n        )))"}


def material(path):
    return {'"oxide_render::material_graph::runtime::GraphMaterial"':
            f'(\n          material: "{path}",\n          parameters: [],\n          textures: [],\n        )'}


def static_collider(shape_size):
    return {'"oxide_physics::components::Collider"': f"Cuboid(\n          size: {v3(shape_size)},\n        )",
            '"oxide_physics::components::RigidBody"': "Static"}


def camera(level, eye, target, far=1000.0):
    level.add("Camera", eye, looking_at(eye, target), **{
        '"bevy_camera::components::Camera3d"': "(\n          depth_load_op: Clear(0.0),\n          depth_texture_usages: (20),\n        )",
        '"bevy_camera::projection::Projection"':
            "Perspective((\n          fov: 0.7853982,\n          aspect_ratio: 1.7777778,\n          near: 0.1,\n"
            f"          far: {f(far)},\n          near_clip_plane: (0.0, 0.0, -1.0, -0.1),\n        ))",
        '"bevy_render::view::Msaa"': "Off",
        '"oxide_render::patina::settings::Patina"':
            "(\n          max_trace_distance: 200.0,\n          scene_detail: 1.0,\n          scene_lighting_update_speed: 1.0,\n          quality: High,\n        )",
        '"{{name}}::fly_camera::FlyCamera"': "(\n          speed: 4.0,\n          fast_speed: 14.0,\n          sensitivity: 0.003,\n        )",
    })


def sky_and_sun(level, time_of_day, weather="engine://weather/clear"):
    level.add("Sky", **{'"oxide_render::sky::Sky"':
        f"(\n          time_of_day: {f(time_of_day)},\n          day_length_minutes: 0.0,\n          latitude: 28.0,\n"
        "          day_of_year: 172.0,\n          north: 0.0,\n          sun_illuminance: 100000.0,\n"
        f"          weather: \"{weather}\",\n          weather_transition: 10.0,\n          auto_exposure: true,\n        )"})
    level.add("Sun", (0, 0, 0), (0.236257, -0.005613, -0.02308, 0.9714), **{
        '"bevy_light::cascade::CascadeShadowConfig"':
            "(\n          bounds: [\n            10.0,\n            24.66212,\n            60.82202,\n            149.99998,\n          ],\n"
            "          overlap_proportion: 0.2,\n          minimum_distance: 0.1,\n        )",
        '"bevy_light::directional_light::DirectionalLight"':
            "(\n          color: LinearRgba((\n            red: 1.0,\n            green: 1.0,\n            blue: 1.0,\n            alpha: 1.0,\n          )),\n"
            "          illuminance: 100000.0,\n          shadow_maps_enabled: true,\n          contact_shadows_enabled: false,\n"
            "          affects_lightmapped_mesh_diffuse: true,\n          shadow_depth_bias: 0.02,\n          shadow_normal_bias: 1.8,\n        )",
    })


def point_light(level, name, at, rgb, intensity, rng):
    r, g, b = rgb
    level.add(name, at, **{'"bevy_light::point_light::PointLight"':
        f"(\n          color: Srgba((\n            red: {f(r)},\n            green: {f(g)},\n            blue: {f(b)},\n            alpha: 1.0,\n          )),\n"
        f"          intensity: {f(intensity)},\n          range: {f(rng)},\n          radius: 0.0,\n          shadow_maps_enabled: true,\n"
        "          contact_shadows_enabled: false,\n          affects_lightmapped_mesh_diffuse: true,\n"
        "          shadow_depth_bias: 0.08,\n          shadow_normal_bias: 0.6,\n          shadow_map_near_z: 0.1,\n        )"})


def patina_level(path):
    lv = Level()
    camera(lv, (13.5, -1.5, 3.6), (-3.0, 6.0, 1.3))
    sky_and_sun(lv, 17.5)
    lv.add("Ground", **plane(80.0), **color((0.45, 0.42, 0.38)), **static_collider((80, 80, 0.02)))

    white, red, green = (0.8, 0.8, 0.8), (0.8, 0.08, 0.06), (0.1, 0.7, 0.12)
    origin = np.array([-4.0, 8.0, 0.0])
    for name, size, at, rgb in [
        ("Cornell Floor", (4.0, 4.0, 0.1), (0.0, 0.0, 0.05), white),
        ("Cornell Ceiling", (4.0, 4.0, 0.1), (0.0, 0.0, 4.05), white),
        ("Cornell Back", (0.1, 4.0, 4.0), (-2.0, 0.0, 2.05), white),
        ("Cornell Left", (4.0, 0.1, 4.0), (0.0, 2.0, 2.05), red),
        ("Cornell Right", (4.0, 0.1, 4.0), (0.0, -2.0, 2.05), green),
        ("Cornell Tall Box", (1.2, 1.2, 2.4), (-0.6, 0.7, 1.3), white),
        ("Cornell Short Box", (1.2, 1.2, 1.2), (0.6, -0.8, 0.7), white),
    ]:
        lv.add(name, origin + np.array(at), **cuboid(size), **color(rgb))
    lv.add("Cornell Light", origin + np.array([0.0, 0.0, 3.99]), **cuboid((1.0, 1.0, 0.02)),
           **material("materials/emissive_warm.oxmat"))
    point_light(lv, "Cornell Point Light", origin + np.array([0.0, 0.0, 3.7]), (1.0, 0.9, 0.75), 400000.0, 12.0)

    # Corridor: the sun enters only through the openings, the rest is bounce light.
    corridor = np.array([10.0, -8.0, 0.0])
    for name, size, at in [
        ("Corridor Left", (12.0, 0.2, 3.0), (0.0, 1.6, 1.5)),
        ("Corridor Right", (12.0, 0.2, 3.0), (0.0, -1.6, 1.5)),
        ("Corridor Roof", (9.0, 3.4, 0.2), (1.5, 0.0, 3.1)),
    ]:
        lv.add(name, corridor + np.array(at), **cuboid(size), **color(white), **static_collider(size))

    # Glossy surfaces for reflections.
    lv.add("Glossy Floor", (1.5, 8.0, 0.01), **cuboid((4.0, 6.0, 0.02)), **material("materials/glossy_floor.oxmat"))
    lv.add("Chrome Sphere", (1.0, 4.5, 0.8), **sphere(0.8), **material("materials/chrome.oxmat"))

    # Isolated emissive panel: it lights the ground and the cubes around it.
    lv.add("Emissive Panel", (4.5, -1.0, 0.6), about_z(35.0), **cuboid((0.1, 2.0, 1.2)),
           **material("materials/emissive_warm.oxmat"))

    # Coloured cubes: their colour bleeds onto the ground and onto each other.
    for name, at, size, degrees, rgb in [
        ("Orange Cube", (3.4, -1.9, 0.5), 1.0, 15, (0.95, 0.42, 0.06)),
        ("Blue Cube", (5.4, -2.3, 0.4), 0.8, -20, (0.06, 0.25, 0.85)),
        ("Yellow Cube", (3.2, 0.2, 0.35), 0.7, 40, (0.95, 0.8, 0.08)),
        ("Purple Cube", (3.5, -1.8, 1.35), 0.7, 5, (0.5, 0.1, 0.7)),
        ("Teal Cube", (5.6, -0.2, 0.3), 0.6, 60, (0.05, 0.65, 0.6)),
    ]:
        lv.add(name, at, about_z(degrees), **cuboid((size, size, size)), **color(rgb))
    lv.write(path)


def facet_level(path):
    rng = random.Random(11)
    lv = Level()
    camera(lv, (14.0, 2.0, 3.2), (-20.0, -2.0, 0.5), far=2000.0)
    sky_and_sun(lv, 17.0)
    lv.add("Ground", **plane(400.0), **color((0.33, 0.3, 0.26)), **static_collider((400, 400, 0.02)))
    count = 0
    # A field of boulders that goes far away: Facet keeps the triangles on screen
    # about the size of a pixel, whatever the distance.
    for row in range(11):
        for col in range(7):
            x = -row * 10.0 + rng.uniform(-3, 3)
            y = (col - 3) * 9.0 + rng.uniform(-3, 3) + row * 0.8
            s = rng.uniform(0.8, 2.4)
            lv.add(f"Boulder {count + 1}", (x, y, 0.0),
                   about_z(rng.uniform(0, 360), rng.uniform(-6, 6), rng.uniform(-6, 6)), (s, s, s),
                   **{'"oxide_runtime::instances::AssetInstance"': '(\n          path: "models/rock.glb",\n        )'})
            count += 1
    # Cliffs on the horizon: the same rock, very large.
    for i in range(6):
        s = rng.uniform(12, 20)
        lv.add(f"Cliff {i + 1}", (-150.0 + rng.uniform(-15, 15), (i - 2.5) * 40.0, -2.0),
               about_z(rng.uniform(0, 360)), (s, s, s * rng.uniform(0.9, 1.4)),
               **{'"oxide_runtime::instances::AssetInstance"': '(\n          path: "models/rock.glb",\n        )'})
    lv.write(path)
    return count + 6


MATERIAL = """(
    version: 1,
    kind: Material,
    settings: (
        blend: Opaque,
        shading: Lit,
        two_sided: false,
        opacity_mask_threshold: 0.333,
        max_wpo_displacement: 0.5,
    ),
    nodes: [(
        id: 1,
        kind: "material_output",
        pos: (0.0, 0.0),
        inputs: {{
{inputs}
        }},
    )],
    links: [],
)
"""


def patrol(stops, speed, wait):
    points = "".join(f"\n            {v3(stop)}," for stop in stops)
    return {'"{{name}}::patrol::Patrol"': f"(\n          stops: [{points}\n          ],\n          speed: {f(speed)},\n          wait: {f(wait)},\n        )"}


def patrol_level(path):
    """A courtyard with two guards: a component of the game with ghosts and handles."""
    lv = Level()
    camera(lv, (-13.0, 0.0, 8.0), (1.0, 0.0, 0.0))
    sky_and_sun(lv, 16.0)
    lv.add("Ground", **plane(40.0), **color((0.42, 0.4, 0.37)), **static_collider((40.0, 40.0, 0.01)))
    stone = (0.62, 0.58, 0.52)
    for i, at in enumerate([(-3.0, -4.0), (-3.0, 4.0), (4.0, -4.0), (4.0, 4.0)]):
        lv.add(f"Pillar {i + 1}", (at[0], at[1], 1.5), **cuboid((0.9, 0.9, 3.0)), **color(stone), **static_collider((0.9, 0.9, 3.0)))
    lv.add("Fountain", (0.5, 0.0, 0.3), **cuboid((3.0, 3.0, 0.6)), **color(stone), **static_collider((3.0, 3.0, 0.6)))
    lv.add("Fountain Ball", (0.5, 0.0, 1.3), **sphere(0.7), **material("materials/chrome.oxmat"))
    # Longer ahead than across: its front, +X, can be seen on the ghosts.
    guard = cuboid((1.1, 0.6, 0.7))
    lv.add("Guard", (-4.5, -5.5, 0.35), **guard, **color((0.85, 0.2, 0.08)),
           **patrol([(10.0, 0.0, 0.0), (10.0, 11.0, 0.0), (0.0, 11.0, 0.0)], 2.5, 0.6))
    lv.add("Flying Guard", (-1.6, -2.1, 2.2), **guard, **color((0.1, 0.35, 0.85)),
           **patrol([(4.2, 0.0, 0.8), (4.2, 4.2, 1.6), (0.0, 4.2, 0.8)], 1.6, 0.3))
    lv.write(path)


def write_material(path, **inputs):
    lines = []
    for key in sorted(inputs):
        v = inputs[key]
        value = f"Vec3(({f(v[0])}, {f(v[1])}, {f(v[2])}))" if isinstance(v, tuple) else f"Float({f(v)})"
        lines.append(f'            "{key}": {value},')
    Path(path).write_text(MATERIAL.format(inputs="\n".join(lines)), encoding="utf-8", newline="\n")


def main():
    root = Path(sys.argv[1])
    (root / "Content/levels").mkdir(parents=True, exist_ok=True)
    # `patrol` alone: the others were changed in the editor since, and are not written again.
    if sys.argv[2:] == ["patrol"]:
        patrol_level(root / "Content/levels/patrol.scn.ron")
        return
    (root / "Content/materials").mkdir(parents=True, exist_ok=True)
    patina_level(root / "Content/levels/patina.scn.ron")
    n = facet_level(root / "Content/levels/facet.scn.ron")
    write_material(root / "Content/materials/glossy_floor.oxmat", base_color=(0.12, 0.12, 0.13), roughness=0.08,
                   specular=0.6)
    write_material(root / "Content/materials/chrome.oxmat", base_color=(0.95, 0.95, 0.95), metallic=1.0,
                   roughness=0.12)
    write_material(root / "Content/materials/emissive_warm.oxmat", base_color=(0.0, 0.0, 0.0),
                   emissive=(40.0, 30.0, 12.0))
    print(f"levels and materials written; {n} rocks in the Facet level")


if __name__ == "__main__":
    main()
