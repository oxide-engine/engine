"""Writes the level, the Actors and the animation graphs of the Motion Matching template.

usage: python make_level.py <template folder>
Axes: X forward, Y right, Z up (docs/axes.md). `{{name}}` is the crate of the project, filled in
when it is created. The clips come from make_clips.py.
"""
import json
import math
import sys
from pathlib import Path

GAME = "{{name}}"
HERE = Path(__file__).parent
MODEL = "characters/mannequin/Mannequin.glb"
SHAPE, COLOR = "oxide_runtime::primitives::Shape", "oxide_runtime::primitives::BaseColor"
COLLIDER, BODY = "oxide_physics::components::Collider", "oxide_physics::components::RigidBody"
FOLDER = "oxide_runtime::folders::EditorFolder"


def n(x):
    x = round(float(x), 5)
    return f"{x:.1f}" if x == int(x) else repr(x)


def vec(*values):
    return "(" + ", ".join(n(v) for v in values) + ")"


def turned(yaw=0.0, pitch=0.0):
    """Around Z, after a tilt around Y: degrees."""
    a, b = math.radians(yaw) / 2, math.radians(pitch) / 2
    return (-math.sin(b) * math.sin(a), math.sin(b) * math.cos(a), math.cos(b) * math.sin(a), math.cos(b) * math.cos(a))


def color(red, green, blue):
    return f"Srgba((red: {n(red)}, green: {n(green)}, blue: {n(blue)}, alpha: 1.0))"


class Scene:
    def __init__(self, first=1):
        self.next, self.entities = first, []

    def add(self, name, at=(0, 0, 0), rotation=(0, 0, 0, 1), scale=(1, 1, 1), folder=None, **rows):
        number, self.next = self.next, self.next + 1
        rows = dict(rows.pop("with_", {}))
        rows |= {
            "bevy_camera::visibility::Visibility": "Inherited",
            "bevy_ecs::name::Name": f'"{name}"',
            "bevy_transform::components::transform::Transform": f"(translation: {vec(*at)}, rotation: {vec(*rotation)}, scale: {vec(*scale)})",
        }
        if folder:
            rows[FOLDER] = f'(path: "{folder}")'
        self.entities.append((number, rows))
        return number

    def text(self):
        out = ["(\n  resources: {},\n  entities: {\n"]
        for number, rows in self.entities:
            out.append(f"    {number}: (\n      components: {{\n")
            out += [f'        "{key}": {value},\n' for key, value in sorted(rows.items())]
            out.append("      },\n    ),\n")
        return "".join(out) + "  },\n)\n"


def character(name, graph, description, icon, extra):
    """An `.oxactor`: the model hangs from the capsule, the root is last."""
    scene = Scene()
    scene.add("Model", at=(0, 0, -0.9), with_={
        "bevy_ecs::hierarchy::ChildOf": "(2)",
        "oxide_runtime::actors::ActorObject": "(id: 1)",
        "oxide_runtime::instances::AssetInstance": f'(path: "{MODEL}")',
    })
    scene.add(name, with_={
        "oxide_animation::animator::Animator": f'(graph: "{graph}", params: [], speed: 1.0, paused: false, root_motion: Apply)',
        "oxide_animation::locomotion::CharacterAnimation": "(fastest_clip: 8.25, strafes: false, speed_halflife: 0.2, turn_halflife: 0.15)",
        "oxide_physics::character::CharacterController": "(max_slope_degrees: 45.0, step_height: 0.3, gravity: 20.0, snap_distance: 0.2, push_mass: 80.0)",
        COLLIDER: "Capsule(radius: 0.35, height: 1.8)",
        BODY: "Kinematic",
        "oxide_runtime::actors::ActorClass": f'(icon: "{icon}", category: "Characters", description: "{description}")',
    } | extra)
    return scene.text()


# ---- The graphs ----------------------------------------------------------------

def clip(name, file, looping="false", more=""):
    return f'        (name: "{name}", source: "movement/{file}.glb#{name}", looping: {looping}, root_motion: true, retarget: true{more}),\n'


def own(name, animation, more):
    return f'        (name: "{name}", source: "{MODEL}#{animation}", {more}),\n'


def player_graph(clips):
    crouched = [name for name in clips if name.startswith("crouch")]
    tagged = "".join(
        f'            (clip: "{name}"' + (', tags: [(name: "crouch", from: 0.0, to: 0.0)]' if name in crouched else "") + "),\n" for name in clips
    )
    return f"""// The player: one Motion Matching node does all of its walking, running, starting, stopping,
// turning and sneaking. Only jumps are states. Double-click the file in the Content Browser to
// see it in the animation editor, and try it there with Try It.
(
    model: "{MODEL}",
    root_bone: "root",
    parameters: [
        (name: "crouch", default: Bool(false)),
        (name: "grounded", default: Bool(true)),
        (name: "jump", default: Trigger),
    ],
    clips: [
{own("jump_start", "Jump_Start", "looping: false, speed: 2.0")}{own("jump_loop", "Jump_Loop", "looping: true")}{own("jump_land", "Jump_Land", "looping: false, speed: 1.4")}{"".join(clip(name, "player") for name in clips)}    ],
    motion_sets: [(
        name: "Movement",
        clips: [
{tagged}        ],
    )],
    graph: (
        nodes: [
            (name: "Body", node: StateMachine(
                default_state: "Movement",
                states: [
                    (name: "Movement", motion: Graph(
                        nodes: [(name: "Find the Pose", node: MotionMatching(set: "Movement", rules: [(tag: "crouch", param: "crouch")]))],
                        output: "Find the Pose",
                    )),
                    (name: "Jump", motion: Clip("jump_start")),
                    (name: "Fall", motion: Clip("jump_loop")),
                    (name: "Land", motion: Clip("jump_land")),
                ],
                transitions: [
                    (from: "Movement", to: "Jump", when: [(param: "jump", test: Triggered)], duration: 0.08, blend: Inertial),
                    (from: "Movement", to: "Fall", when: [(param: "grounded", test: IsFalse)], duration: 0.2),
                    (from: "Jump", to: "Land", when: [(param: "grounded", test: IsTrue)], exit_time: Some(0.5), duration: 0.08),
                    (from: "Jump", to: "Fall", exit_time: Some(0.8), duration: 0.15),
                    (from: "Fall", to: "Land", when: [(param: "grounded", test: IsTrue)], duration: 0.06),
                    (from: "Land", to: "Movement", exit_time: Some(0.25), duration: 0.25, blend: Inertial),
                ],
            )),
            (name: "Feet", node: FootIk(pose: "Body")),
        ],
        output: "Feet",
    ),
)
"""


def walkers_graph(styles):
    names = sorted({name.split("_")[0] for name, *_ in styles})
    clips = "".join(f'            (clip: "{name}", tags: [(name: "{name.split("_")[0]}", from: 0.0, to: 0.0)]),\n' for name, *_ in styles)
    rules = ", ".join(f'(tag: "{name}", param: "{name}")' for name in names)
    return f"""// The walkers: a motion set with the ways to walk of several people, from motion capture (The
// 100STYLE Dataset, CC BY 4.0: see movement/CREDITS.md). Each way has a tag, and the parameter
// with the same name asks for it.
(
    model: "{MODEL}",
    root_bone: "root",
    parameters: [
{"".join(f'        (name: "{name}", default: Bool({str(name == "relaxed").lower()})),' + chr(10) for name in names)}    ],
    clips: [
{"".join(clip(name, "styles") for name, *_ in styles)}    ],
    motion_sets: [(
        name: "Ways to Walk",
        clips: [
{clips}        ],
    )],
    graph: (
        nodes: [
            (name: "Find the Pose", node: MotionMatching(set: "Ways to Walk", rules: [{rules}])),
            (name: "Feet", node: FootIk(pose: "Find the Pose")),
        ],
        output: "Feet",
    ),
)
"""


# ---- The level -------------------------------------------------------------------

FLOOR, LINE, WARM, COOL, DARK = (0.46, 0.47, 0.5), (0.62, 0.63, 0.66), (0.9, 0.42, 0.13), (0.16, 0.42, 0.75), (0.2, 0.21, 0.24)


def block(scene, name, at, size, tint, rotation=(0, 0, 0, 1), solid=True, folder=None):
    rows = {SHAPE: f"Cuboid(size: {vec(*size)})", COLOR: f"({color(*tint)})"}
    if solid:
        rows |= {COLLIDER: f"Cuboid(size: {vec(*size)})", BODY: "Static"}
    scene.add(name, at=at, rotation=rotation, with_=rows, folder=folder)


def post(scene, name, at, tint, folder):
    rows = {SHAPE: "Cylinder(radius: 0.12, height: 1.4)", COLOR: f"({color(*tint)})", COLLIDER: "Cylinder(radius: 0.12, height: 1.4)", BODY: "Static"}
    scene.add(name, at=(at[0], at[1], 0.7), with_=rows, folder=folder)


def level():
    scene = Scene(4294960000)
    scene.add("Camera", at=(-6, 0, 2.2), rotation=(0.461427, -0.461427, -0.535803, 0.535803), with_={
        "bevy_camera::components::Camera3d": "(depth_load_op: Clear(0.0), depth_texture_usages: (20))",
        "bevy_camera::projection::Projection": "Perspective((fov: 0.8726646, aspect_ratio: 1.777778, near: 0.1, far: 1000.0, near_clip_plane: (0.0, 0.0, -1.0, -0.1)))",
        "bevy_render::view::Msaa": "Off",
        "oxide_gameplay::cameraman::Cameraman": "(mode: ThirdPerson)",
        "oxide_render::patina::settings::Patina": "(max_trace_distance: 200.0, scene_detail: 1.0, scene_lighting_update_speed: 1.0, quality: High)",
    })
    scene.add("Player", at=(0, 0, 0.9), with_={"oxide_runtime::actors::Actor": '(actor: "characters/player.oxactor", changes: [])'})
    scene.add("Sky", with_={"oxide_render::sky::Sky": '(time_of_day: 16.2, day_length_minutes: 0.0, latitude: 28.0, day_of_year: 172.0, north: 0.0, sun_illuminance: 100000.0, weather: "engine://weather/partly_cloudy", weather_transition: 10.0, auto_exposure: true)'})
    scene.add("Sun", rotation=(0.236257, -0.005613, -0.02308, 0.9714), with_={
        "bevy_light::cascade::CascadeShadowConfig": "(bounds: [10.0, 24.66212, 60.82202, 149.99998], overlap_proportion: 0.2, minimum_distance: 0.1)",
        "bevy_light::directional_light::DirectionalLight": "(color: LinearRgba((red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)), illuminance: 100000.0, shadow_maps_enabled: true, contact_shadows_enabled: false, affects_lightmapped_mesh_diffuse: true, shadow_depth_bias: 0.02, shadow_normal_bias: 1.8)",
    })
    block(scene, "Ground", (0, 0, -0.25), (64, 64, 0.5), FLOOR)
    # A line every two metres: a foot that slides would show.
    for k in range(-15, 16):
        block(scene, f"Line X {k}", (0, k * 2, 0.001), (64, 0.03, 0.004), LINE, solid=False, folder="Lines")
        block(scene, f"Line Y {k}", (k * 2, 0, 0.001), (0.03, 64, 0.004), LINE, solid=False, folder="Lines")
    # Posts to weave between, walking and running.
    for k in range(7):
        post(scene, f"Slalom {k + 1}", (4 + k * 2.5, -8 + (0.35 if k % 2 else -0.35)), WARM, "Slalom")
    # Posts in a circle, to go around.
    for k in range(10):
        angle = math.tau * k / 10
        post(scene, f"Circle {k + 1}", (-14 + 3.5 * math.cos(angle), -8 + 3.5 * math.sin(angle)), COOL, "Circle")
    # Up a ramp and down some steps.
    block(scene, "Ramp", (-9.12, 9, 0.44), (4.2, 3, 0.2), DARK, turned(0, -14), folder="Platform")
    block(scene, "Platform", (-5, 9, 0.5), (4.4, 3, 1.0), DARK, folder="Platform")
    for k in range(4):
        height = 0.8 - k * 0.2
        block(scene, f"Step {k + 1}", (-2.6 + k * 0.45, 9, height / 2), (0.45, 3, height), DARK, folder="Platform")
    # Corridors with sharp corners.
    for name, at, size in [("Wall 1", (6, 6, 0.6), (8, 0.3, 1.2)), ("Wall 2", (10, 9, 0.6), (0.3, 6.3, 1.2)), ("Wall 3", (4.5, 9, 0.6), (8, 0.3, 1.2)), ("Wall 4", (6, 12, 0.6), (8.3, 0.3, 1.2))]:
        block(scene, name, at, size, COOL, folder="Corners")
    walkers = [("Relaxed", 0.8), ("Old", 0.35), ("Proud", 0.95), ("Drunk", 0.9), ("Zombie", 0.6), ("Rushed", 1.5)]
    for k, (style, speed) in enumerate(walkers):
        angle = math.tau * k / len(walkers)
        at = (17 + 3.5 * math.cos(angle), 0 + 3.5 * math.sin(angle), 0.9)
        def change(field, value):
            return f'(object: "", component: "{GAME}::walker::Walker", field: "{field}", value: "{value}", removed: false, entity: None)'

        changes = ", ".join([change(".style", f'\\"{style.lower()}\\"'), change(".speed", n(speed))])
        scene.add(f"{style} Walker", at=at, rotation=turned(math.degrees(angle)), folder="Walkers", with_={
            "oxide_runtime::actors::Actor": f'(actor: "characters/walker.oxactor", changes: [{changes}])',
        })
    return scene.text()


def main():
    content = Path(sys.argv[1]) / "Content"
    chosen = list(json.loads((HERE / "chosen.json").read_text(encoding="utf-8")))
    styles = json.loads((HERE / "styles.json").read_text(encoding="utf-8"))
    files = {
        "characters/player.oxanim": player_graph(chosen),
        "characters/walkers.oxanim": walkers_graph(styles),
        "characters/player.oxactor": character("Player", "characters/player.oxanim", "The Mannequin steered by the player, animated by motion matching", "player-third-person", {
            "oxide_gameplay::character::ThirdPersonController": "(walk_speed: 1.4, run_speed: 3.6, jump_speed: 5.0, turn_rate: 12.0)",
            "oxide_gameplay::flow::PlayerPawn": "()",
            f"{GAME}::crouch::Crouch": "(speed: 0.8, down: false)",
        }),
        "characters/walker.oxactor": character("Walker", "characters/walkers.oxanim", "Somebody who walks around in their own way", "character", {
            f"{GAME}::walker::Walker": '(style: "relaxed", speed: 0.8, center: (17.0, 0.0, 0.9), radius: 7.0, rest: 2.5)',
        }),
        "levels/main.scn.ron": level(),
    }
    for name, text in files.items():
        path = content / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")
        print(path)


if __name__ == "__main__":
    main()
