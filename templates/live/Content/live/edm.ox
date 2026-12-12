// The EDM levels of the Live demo: effects choreographed on the structure
// of the track, read from its offline analysis (`track.*`, `docs/live.md`,
// "Track analysis"), not only on its hits. Each level runs its own patch
// (Live Settings › level patches) and starts its track (`LevelMusic`).
//
// - Build-up: the strobe gets faster, embers rise, the heads and the camera
//   close in, the beacon swells (`track.drop_ramp`).
// - Drop: lasers, a burst of sparks, a white flash in the fog, the colour
//   changes and the heads sweep fast (`track.on_drop`, `track.is(Drop)`).
// - Intro, breaks and outro: slow, dim, one colour per section.
//
// The lasers draw only once armed (Live panel › Arm Lasers, or
// `oxide editor live.laser.arm armed=true`).

/// "Dance the Night Away II" (`levels/night_away.scn.ron`): warm, four
/// heads on the truss, a beacon in the middle, a strobe bar at the front.
patch NightAway {
    /// Kick and bass.
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 160ms)
    /// A flash on every kick.
    signal hit = audio.bus("Music").kick().pulse(180ms)
    signal build = track.is(Build)
    signal drop = track.is(Drop)
    /// Intro, breaks and outro.
    signal calm = 1.0 - build - drop
    /// 0 -> 1 over the eight bars before a drop (never inside a drop).
    signal tension = track.drop_ramp(32.0) * (1.0 - drop)
    /// The blast when a drop starts, falling over a second and a half.
    signal boom = track.on_drop().pulse(1500ms)
    /// Faster and faster during the build-up: 1, 2, 4, then 8 flashes a beat.
    signal rate = pow(2.0, (tension * 3.99).floor())
    signal strobe = (1.0 - step(0.3, (track.beats() * rate).fract())) * build
    /// The heads: slow and wide in the calm, closing on the centre during
    /// the build-up, fast and wide in the drop.
    signal slow = lfo(sine, period: 16.0).range(-35.0, 35.0)
    signal fast = lfo(sine, period: 2.0).range(-70.0, 70.0)
    signal pan = mix(slow * (1.0 - tension), fast, drop)
    signal tilt = mix(mix(30.0, 6.0, tension), lfo(triangle, period: 4.0).range(15.0, 55.0), drop)
    /// How bright the rig is: low in the calm, rising with the tension, on
    /// the kicks in the drop.
    signal level = calm * 0.2 + build * (0.25 + tension * 0.75) + drop * (0.45 + kick * 0.55)
    /// One colour per section; the drops turn through the warm half.
    signal hue = track.section() * 0.17 + drop * clock.phase(16.0) * 0.2

    bind Fixture("Head 1").pan <- pan * 1.0
    bind Fixture("Head 1").tilt <- tilt
    bind Fixture("Head 1").dimmer <- level + boom
    bind Fixture("Head 1").color <- hsv(hue + 0.00, 0.85, 1.0)
    bind Fixture("Head 2").pan <- pan * 0.4
    bind Fixture("Head 2").tilt <- tilt
    bind Fixture("Head 2").dimmer <- level + boom
    bind Fixture("Head 2").color <- hsv(hue + 0.04, 0.85, 1.0)
    bind Fixture("Head 3").pan <- pan * -0.4
    bind Fixture("Head 3").tilt <- tilt
    bind Fixture("Head 3").dimmer <- level + boom
    bind Fixture("Head 3").color <- hsv(hue + 0.08, 0.85, 1.0)
    bind Fixture("Head 4").pan <- pan * -1.0
    bind Fixture("Head 4").tilt <- tilt
    bind Fixture("Head 4").dimmer <- level + boom
    bind Fixture("Head 4").color <- hsv(hue + 0.12, 0.85, 1.0)

    bind Fixture("Strobe Bar").dimmer <- strobe + drop * hit + boom
    bind Fixture("Strobe Bar").color <- mix(hsv(hue, 0.6, 1.0), rgb(1.0, 1.0, 1.0), build)

    // Lasers only in the drops: a new shape every four bars.
    bind Laser("Night Laser").power <- drop * 0.6
    bind Laser("Night Laser").shape <- track.bar() * 0.25
    bind Laser("Night Laser").rotation <- track.beats() * 22.5
    bind Laser("Night Laser").size <- 0.3 + kick * 0.3 + boom * 0.4
    bind Laser("Night Laser").color <- hsv(hue + 0.5, 1.0, 1.0)

    bind ParticleEffect("Riser FX").spawn_rate <- build * (40.0 + tension * 900.0)
    bind ParticleEffect("Drop Burst").spawn_rate <- boom * 6000.0 + drop * hit * 600.0

    bind Entity("Beacon").material.emissive <- hsv(hue, 0.9, 1.0) * (0.2 + tension * 3.0 + drop * (1.0 + hit * 4.0) + boom * 10.0)
    bind Entity("Beacon").scale <- vec3(1.0, 1.0, 1.0) * (0.6 + tension * 0.5 + drop * kick * 0.5 + boom * 0.6)
    bind Light("Floor Glow").color <- hsv(hue, 0.8, 1.0)
    bind Light("Floor Glow").intensity <- (0.15 + calm * 0.25 + drop * kick + boom * 3.0) * 150000.0
    bind RenderSettings.height_fog.color <- mix(hsv(hue, 0.45, 0.75), rgb(1.0, 1.0, 1.0) * 3.0, boom)
    // The camera moves in during the build-up and jumps back on the drop.
    bind Entity("Night Camera").position <- vec3(tension * 4.0 - 11.0, 0.0, 3.2 + tension * 1.0)
}

/// "Electro Prologue" (`levels/prologue.scn.ron`): cold, a ring of shards
/// that closes during the build-up and explodes on the drop.
patch Prologue {
    /// Kick and bass.
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 160ms)
    /// A flash on every kick.
    signal hit = audio.bus("Music").kick().pulse(180ms)
    signal build = track.is(Build)
    signal drop = track.is(Drop)
    /// Intro, breaks and outro.
    signal calm = 1.0 - build - drop
    /// 0 -> 1 over the eight bars before a drop (never inside a drop).
    signal tension = track.drop_ramp(32.0) * (1.0 - drop)
    /// The blast when a drop starts, falling over a second and a half.
    signal boom = track.on_drop().pulse(1500ms)
    /// Faster and faster during the build-up: 1, 2, 4, then 8 flashes a beat.
    signal rate = pow(2.0, (tension * 3.99).floor())
    signal strobe = (1.0 - step(0.3, (track.beats() * rate).fract())) * build
    /// The heads: slow and wide in the calm, closing on the centre during
    /// the build-up, fast and wide in the drop.
    signal slow = lfo(sine, period: 16.0).range(-35.0, 35.0)
    signal fast = lfo(sine, period: 2.0).range(-70.0, 70.0)
    signal pan = mix(slow * (1.0 - tension), fast, drop)
    signal tilt = mix(mix(30.0, 6.0, tension), lfo(triangle, period: 4.0).range(15.0, 55.0), drop)
    /// How bright the rig is: low in the calm, rising with the tension, on
    /// the kicks in the drop.
    signal level = calm * 0.2 + build * (0.25 + tension * 0.75) + drop * (0.45 + kick * 0.55)
    /// Blue to magenta, one colour per section.
    signal hue = 0.55 + track.section() * 0.07 + drop * clock.phase(16.0) * 0.15
    /// The ring: closes during the build-up, bursts open on the drop.
    signal ring = mix(1.0 - tension * 0.65, 1.35 + kick * 0.2, drop) + boom * 1.2
    signal glow = 0.1 + tension * 2.5 + drop * (0.5 + hit * 3.0) + boom * 8.0

    bind Fixture("Beam 1").pan <- pan * 1.0
    bind Fixture("Beam 1").tilt <- tilt
    bind Fixture("Beam 1").dimmer <- level + boom
    bind Fixture("Beam 1").color <- hsv(hue + 0.00, 0.85, 1.0)
    bind Fixture("Beam 2").pan <- pan * 0.45
    bind Fixture("Beam 2").tilt <- tilt
    bind Fixture("Beam 2").dimmer <- level + boom
    bind Fixture("Beam 2").color <- hsv(hue + 0.06, 0.85, 1.0)
    bind Fixture("Beam 3").pan <- pan * -0.45
    bind Fixture("Beam 3").tilt <- tilt
    bind Fixture("Beam 3").dimmer <- level + boom
    bind Fixture("Beam 3").color <- hsv(hue + 0.12, 0.85, 1.0)
    bind Fixture("Beam 4").pan <- pan * -1.0
    bind Fixture("Beam 4").tilt <- tilt
    bind Fixture("Beam 4").dimmer <- level + boom
    bind Fixture("Beam 4").color <- hsv(hue + 0.18, 0.85, 1.0)

    bind Fixture("Pulse Bar").dimmer <- strobe + drop * hit + boom
    bind Fixture("Pulse Bar").color <- mix(hsv(hue, 0.7, 1.0), rgb(1.0, 1.0, 1.0), build)

    bind Laser("Prologue Laser").power <- drop * 0.6
    bind Laser("Prologue Laser").shape <- track.bar() * 0.25 + 0.5
    bind Laser("Prologue Laser").rotation <- track.beats() * -22.5
    bind Laser("Prologue Laser").size <- 0.35 + kick * 0.25 + boom * 0.4
    bind Laser("Prologue Laser").color <- hsv(hue + 0.3, 1.0, 1.0)

    bind Entity("Ring").scale <- vec3(1.0, 1.0, 1.0) * ring
    bind Entity("Ring").rotation <- vec3(0.0, 0.0 - (track.beats() * 0.1 + tension * 6.0 + drop * track.beats() * 0.3), 0.0)
    bind Entity("Shard 0").material.emissive <- hsv(hue + 0.000, 0.8, 1.0) * glow
    bind Entity("Shard 1").material.emissive <- hsv(hue + 0.012, 0.8, 1.0) * glow
    bind Entity("Shard 2").material.emissive <- hsv(hue + 0.025, 0.8, 1.0) * glow
    bind Entity("Shard 3").material.emissive <- hsv(hue + 0.037, 0.8, 1.0) * glow
    bind Entity("Shard 4").material.emissive <- hsv(hue + 0.050, 0.8, 1.0) * glow
    bind Entity("Shard 5").material.emissive <- hsv(hue + 0.062, 0.8, 1.0) * glow
    bind Entity("Shard 6").material.emissive <- hsv(hue + 0.075, 0.8, 1.0) * glow
    bind Entity("Shard 7").material.emissive <- hsv(hue + 0.088, 0.8, 1.0) * glow
    bind Entity("Shard 8").material.emissive <- hsv(hue + 0.100, 0.8, 1.0) * glow
    bind Entity("Shard 9").material.emissive <- hsv(hue + 0.112, 0.8, 1.0) * glow
    bind Entity("Shard 10").material.emissive <- hsv(hue + 0.125, 0.8, 1.0) * glow
    bind Entity("Shard 11").material.emissive <- hsv(hue + 0.137, 0.8, 1.0) * glow

    bind ParticleEffect("Embers").spawn_rate <- build * (40.0 + tension * 900.0)
    bind ParticleEffect("Shatter").spawn_rate <- boom * 6000.0 + drop * hit * 600.0
    bind ParticleEffect("Shatter").color.middle <- hsv(hue, 0.8, 1.0)
    bind Light("Core Glow").color <- hsv(hue, 0.7, 1.0)
    bind Light("Core Glow").intensity <- (0.15 + calm * 0.25 + drop * kick + boom * 3.0) * 120000.0
    bind RenderSettings.height_fog.color <- mix(hsv(hue, 0.5, 0.75), rgb(1.0, 1.0, 1.0) * 3.0, boom)
    bind Entity("Prologue Camera").position <- vec3(tension * 4.5 - 11.0, 0.0, 3.2 - tension * 0.6)
}
