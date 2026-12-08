/// The virtual stage of the Live demo (`levels/stage.scn.ron`): moving
/// heads, a wash, an LED bar, a projector, an LED wall and a laser, all
/// following the music.
///
/// The binds win over the fixtures' own settings and over a DMX console;
/// what they write goes away at Stop. The laser draws only after someone
/// arms it (Live panel › Arm Lasers, or `oxide editor live.laser.arm
/// armed=true`): every Play starts disarmed.
patch Stage {
    /// Kick and bass.
    @node(0, 0)
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 160ms)
    /// Snare and pads.
    @node(0, 80)
    signal mids = audio.bus("Music").band(Mid).smooth(80ms)
    /// A flash on every kick.
    @node(0, 160)
    signal hit = audio.bus("Music").kick().pulse(180ms)
    /// One turn of the colour wheel every four bars.
    @node(0, 240)
    signal hue = clock.phase(16.0)
    /// The moving heads sweep over two bars.
    @node(0, 320)
    signal sweep = lfo(sine, period: 8.0).range(-55.0, 55.0)
    /// A slower tilt.
    @node(0, 400)
    signal nod = lfo(triangle, period: 16.0).range(10.0, 40.0)

    bind Fixture("Spot L").pan <- sweep
    bind Fixture("Spot R").pan <- sweep * -1.0
    bind Fixture("Spot L").tilt <- nod
    bind Fixture("Spot R").tilt <- nod
    bind Fixture("Spot L").color <- hsv(hue, 0.9, 1.0)
    bind Fixture("Spot R").color <- hsv(hue + 0.33, 0.9, 1.0)
    bind Fixture("Spot L").dimmer <- 0.35 + kick * 0.65
    bind Fixture("Spot R").dimmer <- 0.35 + kick * 0.65

    bind Fixture("Front Wash").dimmer <- 0.15 + mids * 0.85
    bind Fixture("Front Wash").color <- hsv(hue + 0.5, 0.8, 1.0)
    bind Fixture("LED Bar").color <- hsv(hue + 0.66, 1.0, 1.0)
    bind Fixture("LED Bar").dimmer <- 0.2 + hit * 0.8

    bind Projector("Projector").brightness <- 2.5 + hit * 4.0
    bind Screen("LED Wall").brightness <- 0.5 + mids * 1.5

    // A new shape every four bars; the drawing turns with the beat.
    bind Laser("Laser").shape <- clock.bar() * 0.25
    bind Laser("Laser").rotation <- clock.beats() * 22.5
    bind Laser("Laser").size <- 0.35 + kick * 0.25
    bind Laser("Laser").color <- hsv(hue + 0.25, 1.0, 1.0)
}
