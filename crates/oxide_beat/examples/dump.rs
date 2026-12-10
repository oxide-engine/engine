//! Prints the analysis of a track with its per-bar features, to check the
//! sections against the energy: `cargo run -p oxide_beat --example dump -- <file>`.

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).ok_or_else(|| anyhow::anyhow!("usage: dump <audio file>"))?;
    let bytes = std::fs::read(&path)?;
    let started = std::time::Instant::now();
    let (analysis, audio) = oxide_beat::sidecar::analyze_bytes(&bytes)?;
    println!("analysed in {:.2} s", started.elapsed().as_secs_f64());
    let grid = analysis.grid();
    println!(
        "duration {:.2} s, bpm {:.3}, first beat {:.3} s, downbeat {} (first downbeat {:.3} s), tempo conf {:.2}, downbeat conf {:.2}",
        analysis.duration, grid.bpm, grid.first_beat, grid.downbeat, grid.first_downbeat(), analysis.detected.tempo_confidence, analysis.detected.downbeat_confidence
    );
    let features = oxide_beat::features::Features::compute(&audio);
    let estimate = oxide_beat::tempo::estimate(&oxide_beat::tempo::onset_envelope(&features.onset, features.fps), features.fps);
    println!("autocorrelation estimate {:.2} BPM (strength {:.2})", estimate.bpm, estimate.strength);
    let cues = oxide_beat::downbeat::beat_cues(&features, &grid, analysis.duration);
    for (p, c) in oxide_beat::downbeat::phase_means(&cues, 4).iter().enumerate() {
        println!("downbeat phase {p}: kick {:.3} loud {:.3} low {:.3} chord {:.3}", c.kick, c.loud, c.low, c.chord);
    }
    let bars = oxide_beat::sections::bars(&features, &grid, analysis.duration);
    let novelty = oxide_beat::sections::novelty(&bars);
    let full = oxide_beat::sections::full_bars(&bars);
    println!("strong novelty {:?}", oxide_beat::sections::boundaries(&novelty));
    println!(" bar   time   loud    low   high  flat onset novelty");
    for (i, bar) in bars.iter().enumerate() {
        let mark = analysis.sections().iter().find(|s| s.bar as usize == i).map(|s| s.kind.label()).unwrap_or("");
        println!(
            "{i:4} {:6.2} {} {:6.1} {:6.1} {:6.1} {:5.3} {:5.2} {:5.2} {}",
            bar.start,
            if full[i] { "F" } else { "." }, bar.loud, bar.low, bar.high, bar.flatness, bar.onsets, novelty[i], mark
        );
    }
    println!("sections:");
    for span in analysis.spans() {
        println!("  {:>8} bar {:3}  {:7.2} – {:7.2} s", span.kind.label(), span.bar, span.start, span.end);
    }
    Ok(())
}
