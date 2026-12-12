/// The garden of the Live demo (`levels/garden.scn.ron`): a Gaussian splat
/// capture of a bouquet (`splats/flowers.spz`) that breathes with the music.
///
/// Every field of `GaussianSplat` is a destination: size of the Gaussians,
/// opacity, tint and intensity, Patina lighting and the deformations
/// (`deform.noise`, `deform.explode`, `deform.twist`, `deform.dissolve`).
patch Garden {
    /// Kick and bass.
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 160ms)
    /// Snare and pads.
    signal mids = audio.bus("Music").band(Mid).smooth(80ms)
    /// Hats and arpeggio.
    signal highs = audio.bus("Music").band(High).follow(attack: 2ms, release: 90ms)
    /// A flash on every kick.
    signal hit = audio.bus("Music").kick().pulse(180ms)
    /// One turn of the colour wheel every four bars.
    signal hue = clock.phase(16.0)

    // The Gaussians swell on the kick, the cloud bursts open a little on
    // every hit and shimmers with the hats.
    bind Entity("Flowers").GaussianSplat.size <- 0.8 + kick * 0.6
    bind Entity("Flowers").GaussianSplat.deform.explode <- hit * 0.12
    bind Entity("Flowers").GaussianSplat.deform.noise <- 0.004 + highs * 0.03
    bind Entity("Flowers").GaussianSplat.intensity <- 0.9 + mids * 0.8 + hit * 0.6
    bind Entity("Flowers").GaussianSplat.tint <- mix(rgb(1.0, 1.0, 1.0), hsv(hue, 0.6, 1.0), 0.35)
    // A slow turn, one revolution every 32 beats.
    bind Entity("Flowers").Transform.rotation <- vec3(0.0, 0.0, 3.14159 - clock.beats() * 0.19635)
}
