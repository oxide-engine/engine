"""Writes the level, the Actors and the ground of the Co-op template.

usage: python make_level.py <template folder>
Axes: X forward, Y right, Z up (docs/axes.md). `{{name}}` is the crate of the project, filled
in when it is created. The models come from make_models.py.
"""
import math
import random
import sys
from pathlib import Path

GAME = "{{name}}"


def n(x):
    x = round(float(x), 5)
    return f"{x:.1f}" if x == int(x) else repr(x)


def vec(*values):
    return "(" + ", ".join(n(v) for v in values) + ")"


def turned(degrees=0.0, tilt=0.0):
    """Around Z, after a tilt around X."""
    a, b = math.radians(degrees) / 2, math.radians(tilt) / 2
    return (math.sin(b) * math.cos(a), math.sin(b) * math.sin(a), math.cos(b) * math.sin(a), math.cos(b) * math.cos(a))


def looking(eye, target):
    """A camera at `eye`: local -Z towards the target, +Y up."""
    f = [t - e for t, e in zip(target, eye)]
    yaw, pitch = math.atan2(f[1], f[0]), math.atan2(f[2], math.hypot(f[0], f[1]))
    forward = (math.cos(pitch) * math.cos(yaw), math.cos(pitch) * math.sin(yaw), math.sin(pitch))
    back = tuple(-v for v in forward)
    right = (math.sin(yaw), -math.cos(yaw), 0.0)
    up = (back[1] * right[2] - back[2] * right[1], back[2] * right[0] - back[0] * right[2], back[0] * right[1] - back[1] * right[0])
    m = [[right[i], up[i], back[i]] for i in range(3)]
    t = m[0][0] + m[1][1] + m[2][2]
    if t > 0:
        s = math.sqrt(t + 1) * 2
        return ((m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s, s / 4)
    i = max(range(3), key=lambda k: m[k][k])
    j, k = (i + 1) % 3, (i + 2) % 3
    s = math.sqrt(1 + m[i][i] - m[j][j] - m[k][k]) * 2
    q = [0.0] * 4
    q[i], q[j], q[k], q[3] = s / 4, (m[j][i] + m[i][j]) / s, (m[k][i] + m[i][k]) / s, (m[k][j] - m[j][k]) / s
    return tuple(q)


def place(at=(0, 0, 0), rotation=(0, 0, 0, 1), scale=1.0):
    s = scale if isinstance(scale, tuple) else (scale,) * 3
    return f"(translation: {vec(*at)}, rotation: {vec(*rotation)}, scale: {vec(*s)})"


class Scene:
    def __init__(self, first=1):
        self.next, self.entities = first, []

    def add(self, name, at=(0, 0, 0), rotation=(0, 0, 0, 1), scale=1.0, parent=None, actor_object=None, **components):
        number, self.next = self.next, self.next + 1
        rows = {
            "bevy_camera::visibility::Visibility": components.pop("visibility", "Inherited"),
            "bevy_ecs::name::Name": f'"{name}"',
            "bevy_transform::components::transform::Transform": place(at, rotation, scale),
        }
        if parent is not None:
            rows["bevy_ecs::hierarchy::ChildOf"] = f"({parent})"
        if actor_object is not None:
            rows["oxide_runtime::actors::ActorObject"] = f"(id: {actor_object})"
        rows.update(components.pop("with_", {}))
        assert not components, components
        self.entities.append((number, rows))
        return number

    def text(self):
        out = ["(\n  resources: {},\n  entities: {\n"]
        for number, rows in self.entities:
            out.append(f"    {number}: (\n      components: {{\n")
            out += [f'        "{key}": {value},\n' for key, value in sorted(rows.items())]
            out.append("      },\n    ),\n")
        return "".join(out) + "  },\n)\n"


MODEL = "oxide_runtime::instances::AssetInstance"
COLLIDER, BODY, SOLID_NOT = "oxide_physics::components::Collider", "oxide_physics::components::RigidBody", "oxide_physics::model::NoCollision"
CLASS = "oxide_runtime::actors::ActorClass"


def model(path):
    return {MODEL: f'(path: "{path}")'}


def about(icon, category, description):
    return {CLASS: f'(icon: "{icon}", category: "{category}", description: "{description}")'}


def light(color, intensity, reach, shadows):
    r, g, b = color
    return {"bevy_light::point_light::PointLight": f"(color: LinearRgba((red: {n(r)}, green: {n(g)}, blue: {n(b)}, alpha: 1.0)), intensity: {n(intensity)}, range: {n(reach)}, radius: 0.1, shadow_maps_enabled: {str(shadows).lower()})"}


def effect(path):
    return {"oxide_render::vfx::ParticleEffect": f'(effect: "{path}", playing: true)'}


FIRELIGHT = (1.0, 0.42, 0.13)


def actor(root, root_with, parts):
    """An `.oxactor`: the root last, as the editor writes it, and its parts."""
    scene = Scene()
    root_number = len(parts) + 1
    for index, (name, options) in enumerate(parts, 1):
        # A part hangs from the root, or from the part `below` says.
        scene.add(name, parent=options.pop("below", root_number), actor_object=index, **options)
    scene.add(root, with_=root_with)
    return scene.text()


def actors():
    controller = "(max_slope_degrees: 45.0, step_height: 0.3, gravity: 20.0, snap_distance: 0.2, push_mass: 80.0)"
    yield "characters/player.oxactor", actor("Player", {
        "oxide_animation::animator::Animator": '(graph: "characters/mannequin/mannequin.oxanim", params: [], speed: 1.0, paused: false, root_motion: Apply)',
        "oxide_animation::locomotion::CharacterAnimation": "(fastest_clip: 8.25)",
        "oxide_gameplay::character::ThirdPersonController": "(walk_speed: 3.4, run_speed: 5.8, jump_speed: 5.0, turn_rate: 12.0)",
        "oxide_gameplay::flow::PlayerPawn": "()",
        "oxide_physics::character::CharacterController": controller,
        COLLIDER: "Capsule(radius: 0.35, height: 1.8)",
        BODY: "Kinematic",
        f"{GAME}::hands::Carrying": "(logs: 0)",
        f"{GAME}::health::Health": "(left: 100.0)",
        **about("player-third-person", "Camp", "A camper: walks, carries wood, can be hurt and helped"),
    }, [
        ("Model", dict(at=(0, 0, -0.9), with_=model("characters/mannequin/Mannequin.glb"))),
        # Its colour is that of the player (src/players.rs).
        ("Pack", dict(at=(-0.2, 0, 0.33), with_={
            "oxide_runtime::primitives::Shape": "Cuboid(size: (0.17, 0.3, 0.38))",
            "oxide_runtime::primitives::BaseColor": "(Srgba((red: 0.95, green: 0.55, blue: 0.15, alpha: 1.0)))",
        })),
        *[(f"Log {i + 1}", dict(below=2, at=(-0.17, 0, -0.1 + 0.15 * i), rotation=turned(90), visibility="Hidden", with_={**model("models/log.glb"), SOLID_NOT: "()"})) for i in range(3)],
    ])
    yield "characters/shade.oxactor", actor("Shade", {
        "oxide_gameplay::nav::NavAgent": "(speed: 3.7, destination: None, arrive_distance: 0.6, repath_secs: 0.4, face_movement: true, height_offset: 0.0)",
        "oxide_physics::character::CharacterController": controller,
        COLLIDER: "Capsule(radius: 0.35, height: 1.8)",
        BODY: "Kinematic",
        "oxide_tarsia::bevy_runtime::TarsiaScript": '(script: "scripts/shade.ox", component: "ShadeMind", enabled: true, overrides: [])',
        f"{GAME}::shades::Shade": "(reach: 1.4, harm: 18.0)",
        **about("character", "Camp", "Comes for the players, and fears the light of a fire"),
    }, [("Model", dict(at=(0, 0, -0.95), with_={**model("models/shade.glb"), SOLID_NOT: "()"}))])
    yield "props/campfire.oxactor", actor("Campfire", {
        f"{GAME}::fire::Fire": "(wood: 60.0, most: 120.0, reach: 9.0, campfire: true)",
        COLLIDER: "Cylinder(radius: 0.75, height: 0.7)",
        BODY: "Static",
        **about("effect", "Camp", "The fire of the camp: the night is lost when it goes out"),
    }, [
        ("Model", dict(with_={**model("models/campfire.glb"), SOLID_NOT: "()"})),
        ("Flames", dict(at=(0, 0, 0.2), with_=effect("effects/fire.oxfx"))),
        ("Smoke", dict(at=(0, 0, 1.1), with_=effect("effects/smoke.oxfx"))),
        ("Sparks", dict(at=(0, 0, 0.3), with_=effect("effects/sparks.oxfx"))),
        ("Light", dict(at=(0, 0, 1.3), with_=light(FIRELIGHT, 500000, 26, True))),
    ])
    yield "props/torch.oxactor", actor("Torch", {
        f"{GAME}::fire::Fire": "(wood: 50.0, most: 50.0, reach: 4.5, campfire: false)",
        **about("effect", "Camp", "Made of a log: keeps the shades away while it burns"),
    }, [
        ("Model", dict(with_={**model("models/torch.glb"), SOLID_NOT: "()"})),
        ("Flames", dict(at=(0, 0, 1.55), with_=effect("effects/torch.oxfx"))),
        ("Light", dict(at=(0, 0, 1.95), with_=light(FIRELIGHT, 150000, 14, False))),
    ])
    yield "props/log.oxactor", actor("Log", {
        f"{GAME}::wood::Log": "()",
        **about("effect", "Camp", "Wood for the fire"),
    }, [("Model", dict(at=(0, 0, 0.09), with_={**model("models/log.glb"), SOLID_NOT: "()"}))])
    for name, trunk in (("pine_tall", 0.3), ("pine", 0.26), ("pine_young", 0.2)):
        yield f"props/{name}.oxactor", actor(name.replace("_", " ").title(), {
            **about("terrain", "Camp", "A tree: only its trunk is in the way"),
        }, [
            ("Model", dict(with_={**model(f"models/{name}.glb"), SOLID_NOT: "()"})),
            ("Trunk", dict(at=(0, 0, 1.25), with_={COLLIDER: f"Cylinder(radius: {n(trunk)}, height: 2.5)", BODY: "Static"})),
        ])


def instance(path):
    return {"oxide_runtime::actors::Actor": f'(actor: "{path}", changes: [])'}


def folder(name):
    return {"oxide_runtime::folders::EditorFolder": f'(path: "{name}")'}


HALF = 36.0


def level():
    rng = random.Random(26)
    s = Scene(4294960001)
    eye = (-7.5, -4.5, 2.7)
    s.add("Camera", eye, looking(eye, (1.0, 0.6, 1.2)), with_={
        "bevy_camera::components::Camera3d": "(depth_load_op: Clear(0.0), depth_texture_usages: (20))",
        "bevy_camera::projection::Projection": "Perspective((fov: 0.8726646, aspect_ratio: 1.7777778, near: 0.1, far: 1000.0, near_clip_plane: (0.0, 0.0, -1.0, -0.1)))",
        "bevy_render::view::Msaa": "Off",
        "oxide_gameplay::cameraman::Cameraman": "(mode: ThirdPerson, target: \"\", transition_seconds: 0.8, third_person: (arm_length: 4.6, target_offset: (0.0, 0.0, 0.75), pitch_degrees: -14.0, fov_degrees: 55.0))",
        "oxide_render::patina::settings::Patina": "(quality: High)",
    })
    s.add("Sky", with_={"oxide_render::sky::Sky": '(time_of_day: 20.0, day_length_minutes: 0.0, latitude: 45.0, day_of_year: 200.0, north: 0.0, sun_illuminance: 100000.0, weather: "engine://weather/clear", weather_transition: 10.0, auto_exposure: true)'})
    s.add("Sun", rotation=(0.236257, -0.005613, -0.02308, 0.9714), with_={
        "bevy_light::directional_light::DirectionalLight": "(color: LinearRgba((red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)), illuminance: 100000.0, shadow_maps_enabled: true)",
    })
    s.add("Ground", (0, 0, -0.1), scale=(HALF * 2 + 60, HALF * 2 + 60, 0.2), with_={
        COLLIDER: "Cuboid(size: (1.0, 1.0, 1.0))", BODY: "Static",
        "oxide_render::material_graph::runtime::GraphMaterial": '(material: "materials/ground.oxmat", parameters: [], textures: [])',
        "oxide_runtime::primitives::Shape": "Cuboid(size: (1.0, 1.0, 1.0))",
    })
    # Only to be seen: nobody gets there, and the paths of the shades do not go there.
    s.add("Far Ground", (0, 0, -0.35), scale=(900, 900, 0.2), with_={
        "oxide_render::material_graph::runtime::GraphMaterial": '(material: "materials/ground.oxmat", parameters: [], textures: [])',
        "oxide_runtime::primitives::Shape": "Cuboid(size: (1.0, 1.0, 1.0))",
    })
    s.add("Campfire", with_=instance("props/campfire.oxactor"))
    for index, angle in enumerate((180, 0, 90, 270)):
        a = math.radians(angle)
        s.add(f"Player Start {index + 1}", (4.2 * math.cos(a), 4.2 * math.sin(a), 0.92), turned(angle + 180), with_={
            "oxide_gameplay::flow::PlayerStart": '(order: 0, actor: "characters/player.oxactor")',
        })
    # The camp.
    s.add("Tent", (5.6, 4.6, 0), turned(220), with_={**model("models/tent.glb"), **folder("Camp")})
    s.add("Tent 2", (6.9, -3.6, 0), turned(152), with_={**model("models/tent.glb"), **folder("Camp")})
    for index, angle in enumerate((40, 128, 232, 318)):
        a = math.radians(angle)
        s.add(f"Bench {index + 1}", (2.35 * math.cos(a), 2.35 * math.sin(a), 0.2), turned(angle + 90), with_={**model("models/bench.glb"), **folder("Camp")})

    # The wood: thicker and thicker, with room between the trunks.
    taken = [(5.6, 4.6, 3.2), (6.9, -3.6, 3.2)]

    def free(x, y, room):
        return all(math.hypot(x - a, y - b) > room + r for a, b, r in taken)

    count = 0
    for _ in range(4000):
        r = 10.5 + (HALF + 12 - 10.5) * rng.random() ** 0.8
        a = rng.uniform(0, math.tau)
        x, y = r * math.cos(a), r * math.sin(a)
        room = 1.9 if r < 24 else 1.35
        if not free(x, y, room):
            continue
        kind = rng.choices(("pine_tall", "pine", "pine_young"), (5, 4, 2) if r > 15 else (2, 4, 4))[0]
        count += 1
        s.add(f"Pine {count}", (x, y, 0), turned(rng.uniform(0, 360)), rng.uniform(0.85, 1.25), with_={**instance(f"props/{kind}.oxactor"), **folder("Wood")})
        taken.append((x, y, 0.6))
        if count == 150:
            break
    for index in range(16):
        for _ in range(100):
            r, a = rng.uniform(9, HALF - 4), rng.uniform(0, math.tau)
            x, y = r * math.cos(a), r * math.sin(a)
            if free(x, y, 1.2):
                big = index % 4 == 0
                s.add(f"Rock {index + 1}", (x, y, -0.12), turned(rng.uniform(0, 360)), rng.uniform(0.7, 1.3), with_={**model("models/boulder.glb" if big else "models/rock.glb"), **folder("Wood")})
                taken.append((x, y, 1.6 if big else 0.9))
                break
    spots = 0
    for _ in range(4000):
        r, a = rng.uniform(9, 27), rng.uniform(0, math.tau)
        x, y = r * math.cos(a), r * math.sin(a)
        if free(x, y, 0.7):
            spots += 1
            s.add(f"Log Spot {spots}", (x, y, 0), with_={f"{GAME}::wood::LogSpot": "()", **folder("Log Spots")})
            taken.append((x, y, 1.8))
            if spots == 34:
                break
    for index in range(170):
        r, a = 3.4 + (HALF - 4) * rng.random() ** 0.75, rng.uniform(0, math.tau)
        x, y = r * math.cos(a), r * math.sin(a)
        s.add(f"Grass {index + 1}", (x, y, 0), turned(rng.uniform(0, 360)), rng.uniform(0.8, 1.5), with_={**model("models/grass.glb"), SOLID_NOT: "()", **folder("Grass")})
    # Nobody walks out of the wood.
    for name, x, y, sx, sy in (("North", HALF, 0, 1, HALF * 2), ("South", -HALF, 0, 1, HALF * 2), ("East", 0, HALF, HALF * 2, 1), ("West", 0, -HALF, HALF * 2, 1)):
        s.add(f"Edge {name}", (x, y, 3), with_={COLLIDER: f"Cuboid(size: {vec(sx, sy, 6)})", BODY: "Static", **folder("Edges")})
    print(f"{len(s.entities)} objects, {count} trees, {spots} log spots")
    return s.text()


def ground():
    node = "(id: {}, kind: \"{}\", pos: ({}, {}){})"
    nodes = [
        node.format(1, "material_output", 0.0, 0.0, ', inputs: {"roughness": Float(0.95)}'),
        node.format(2, "color_parameter", -760.0, -260.0, ', props: {"default": Color((0.030, 0.050, 0.018, 1.0)), "name": Text("Moss")}'),
        node.format(3, "color_parameter", -760.0, -60.0, ', props: {"default": Color((0.085, 0.056, 0.032, 1.0)), "name": Text("Earth")}'),
        node.format(4, "noise_fbm", -760.0, 160.0, ', props: {"octaves": Int(5)}, inputs: {"scale": Float(0.45)}'),
        node.format(5, "remap", -460.0, 160.0, ', inputs: {"in_min": Float(0.42), "in_max": Float(0.6)}'),
        node.format(6, "lerp", -120.0, -60.0, ""),
        node.format(7, "clamp", -280.0, 160.0, ', inputs: {"min": Float(0.0), "max": Float(1.0)}'),
    ]
    link = "(from: (node: {}, pin: \"{}\"), to: (node: {}, pin: \"{}\"))"
    links = [link.format(4, "out", 5, "value"), link.format(2, "rgb", 6, "a"), link.format(3, "rgb", 6, "b"), link.format(5, "out", 7, "value"), link.format(7, "out", 6, "alpha"), link.format(6, "out", 1, "base_color")]
    settings = "(blend: Opaque, shading: Lit, two_sided: false, weather: Automatic, opacity_mask_threshold: 0.333, max_wpo_displacement: 0.5, displacement_magnitude: 0.1, displacement_center: 0.5, tessellation_edge: 0.05)"
    return "(\n    version: 1,\n    kind: Material,\n    settings: %s,\n    nodes: [\n        %s,\n    ],\n    links: [\n        %s,\n    ],\n)\n" % (settings, ",\n        ".join(nodes), ",\n        ".join(links))


def main():
    content = Path(sys.argv[1]) / "Content"
    files = dict(actors())
    files["levels/camp.scn.ron"] = level()
    files["materials/ground.oxmat"] = ground()
    for path, text in files.items():
        (content / path).parent.mkdir(parents=True, exist_ok=True)
        (content / path).write_text(text, encoding="utf-8", newline="\n")


main()
