/// The club of the Live demo: the stage follows the music and, if a MIDI or
/// OSC control is learnt as "Intensity", a knob. Open this file in the
/// editor to see the patches as node graphs (Graph/Text in the toolbar).
///
/// Signals and binds run every frame; binds move the scene while the game
/// plays (in the editor: during Play). `@persistent`: the patch belongs to
/// the game and keeps going when the level changes.
@persistent
patch Club {
    /// Overall brightness of the core, set by the knob (see `on tick`).
    @range(0.2..3.0)
    gain: float = 1.0

    /// Kick and bass: low band, fast attack, slower release.
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 160ms)
    /// Snare and pads: the mid band, smoothed.
    signal mids = audio.bus("Music").band(Mid).smooth(80ms)
    /// Hats and arpeggio: the high band.
    signal highs = audio.bus("Music").band(High).follow(attack: 2ms, release: 90ms)
    /// A flash on every kick.
    signal hit = audio.bus("Music").kick().pulse(180ms)
    /// One turn of the colour wheel every four bars.
    signal hue = clock.phase(16.0)
    /// A slow breath over two bars.
    signal swell = lfo(sine, period: 8.0).range(0.35, 1.0)
    /// A knob learnt as "Intensity" (0 while nothing is connected).
    signal knob = midi.control("Intensity")

    bind Entity("Core").Transform.scale <- vec3(1.0, 1.0, 1.0) * (0.75 + kick * 0.8)
    bind Entity("Core").material.emissive <- hsv(hue, 0.85, 1.0) * (0.3 + hit * 3.0) * gain
    bind Light("Kick Light").intensity <- (0.1 + kick * 0.5 + hit * 0.4) * 400000.0
    bind Light("Wash").color <- hsv(hue + 0.5, 0.75, 1.0)
    bind Light("Wash").intensity <- swell * (150000.0 + mids * 900000.0)
    bind ParticleEffect("Sparks").spawn_rate <- 15.0 + hit * 700.0 + highs * 150.0
    bind RenderSettings.height_fog.density <- 0.015 + mids * 0.05
    bind Entity("Orbit").Transform.rotation <- vec3(0.0, 0.0, clock.beats() * -0.3927)

    /// Logic runs at the fixed tick, like the rest of Tarsia: the knob sets
    /// the gain when it is moved away from zero.
    on tick(dt) {
        if knob > 0.01 {
            gain = 0.2 + knob * 2.8
        }
    }
}

/// The spectrum bars: a level patch (not `@persistent`). A level chooses
/// its level patches in the Live panel (saved with the level): the second
/// club leaves this one out, so its bars stay still.
patch Spectrum {
    bind Entity("Band 0").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 0) * 5.0)
    bind Entity("Band 1").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 1) * 5.0)
    bind Entity("Band 2").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 2) * 5.0)
    bind Entity("Band 3").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 3) * 5.0)
    bind Entity("Band 4").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 4) * 5.0)
    bind Entity("Band 5").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 5) * 5.0)
    bind Entity("Band 6").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 6) * 5.0)
    bind Entity("Band 7").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 7) * 5.0)
    bind Entity("Band 8").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 8) * 5.0)
    bind Entity("Band 9").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 9) * 5.0)
    bind Entity("Band 10").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 10) * 5.0)
    bind Entity("Band 11").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 11) * 5.0)
    bind Entity("Band 12").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 12) * 5.0)
    bind Entity("Band 13").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 13) * 5.0)
    bind Entity("Band 14").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 14) * 5.0)
    bind Entity("Band 15").Transform.scale <- vec3(1.0, 1.0, 0.1 + audio.spectrum("Music", 15) * 5.0)

    bind Entity("Band 0").material.emissive <- hsv(0.550, 0.8, 1.0) * audio.spectrum("Music", 0) * 3.0
    bind Entity("Band 1").material.emissive <- hsv(0.575, 0.8, 1.0) * audio.spectrum("Music", 1) * 3.0
    bind Entity("Band 2").material.emissive <- hsv(0.600, 0.8, 1.0) * audio.spectrum("Music", 2) * 3.0
    bind Entity("Band 3").material.emissive <- hsv(0.625, 0.8, 1.0) * audio.spectrum("Music", 3) * 3.0
    bind Entity("Band 4").material.emissive <- hsv(0.650, 0.8, 1.0) * audio.spectrum("Music", 4) * 3.0
    bind Entity("Band 5").material.emissive <- hsv(0.675, 0.8, 1.0) * audio.spectrum("Music", 5) * 3.0
    bind Entity("Band 6").material.emissive <- hsv(0.700, 0.8, 1.0) * audio.spectrum("Music", 6) * 3.0
    bind Entity("Band 7").material.emissive <- hsv(0.725, 0.8, 1.0) * audio.spectrum("Music", 7) * 3.0
    bind Entity("Band 8").material.emissive <- hsv(0.750, 0.8, 1.0) * audio.spectrum("Music", 8) * 3.0
    bind Entity("Band 9").material.emissive <- hsv(0.775, 0.8, 1.0) * audio.spectrum("Music", 9) * 3.0
    bind Entity("Band 10").material.emissive <- hsv(0.800, 0.8, 1.0) * audio.spectrum("Music", 10) * 3.0
    bind Entity("Band 11").material.emissive <- hsv(0.825, 0.8, 1.0) * audio.spectrum("Music", 11) * 3.0
    bind Entity("Band 12").material.emissive <- hsv(0.850, 0.8, 1.0) * audio.spectrum("Music", 12) * 3.0
    bind Entity("Band 13").material.emissive <- hsv(0.875, 0.8, 1.0) * audio.spectrum("Music", 13) * 3.0
    bind Entity("Band 14").material.emissive <- hsv(0.900, 0.8, 1.0) * audio.spectrum("Music", 14) * 3.0
    bind Entity("Band 15").material.emissive <- hsv(0.925, 0.8, 1.0) * audio.spectrum("Music", 15) * 3.0
}

/// A low-pass filter on the music bus, closed by a control learnt as
/// "Filter" (fully open while nothing is connected). Bus destinations write
/// the mixer while the game plays and put the value back when they stop.
patch Filter {
    /// The learnt control, smoothed so the filter does not click.
    signal amount = midi.control("Filter").smooth(50ms)
    bind Bus("Music").low_pass.cutoff_hz <- 20000.0 - amount * 19400.0
}

/// The microphone takes over when the music stops: speak, clap or play near
/// it and the satellites light up. The line-in is on in this project
/// (`a.line_in.enabled` in `Live Demo.oxideprj`); choose the device, the gain
/// and the monitor in the Live panel (Line In) or with
/// `oxide editor live.line_in.set device=...`. "Stop Music" in the Live panel
/// silences the track during Play.
@persistent
patch Voice {
    /// The music: up at once, down a second after it stops.
    signal music = audio.bus("Music").level().follow(attack: 20ms, release: 1s)
    /// 1 while the music is silent.
    signal quiet = (1.0 - music * 3.0).clamp(0.0, 1.0)
    /// The level of the line-in, while the music is silent.
    signal voice = audio.bus("Line In").level().follow(attack: 10ms, release: 250ms) * quiet
    /// A flash on every hit (a clap, a word).
    signal clap = audio.bus("Line In").onset().pulse(300ms) * quiet

    bind Entity("Satellite 0").material.emissive <- hsv(0.000, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 1").material.emissive <- hsv(0.125, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 2").material.emissive <- hsv(0.250, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 3").material.emissive <- hsv(0.375, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 4").material.emissive <- hsv(0.500, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 5").material.emissive <- hsv(0.625, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 6").material.emissive <- hsv(0.750, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
    bind Entity("Satellite 7").material.emissive <- hsv(0.875, 0.7, 1.0) * (voice * 8.0 + clap * 12.0)
}
