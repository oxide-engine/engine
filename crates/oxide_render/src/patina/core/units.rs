//! Le costanti di distanza della specifica, convertite in metri.
//!
//! La specifica è scritta in centimetri (le "unità" del motore da cui deriva la
//! descrizione); Bevy lavora in metri. Tutte le distanze passano da qui, così la
//! conversione è in un posto solo e il test sotto la controlla.

/// Centimetri della specifica per metro di Oxide.
pub const SPEC_UNITS_PER_METER: f32 = 100.0;

/// Converte una distanza della specifica (centimetri) in metri.
pub const fn spec(units: f32) -> f32 {
    units / SPEC_UNITS_PER_METER
}

/// `gi.DiffuseIndirect.SurfaceBias`: spostamento dell'origine dei raggi lungo la normale.
pub const SURFACE_BIAS: f32 = spec(5.0);
/// `gi.DiffuseIndirect.MinSampleRadius`.
pub const MIN_SAMPLE_RADIUS: f32 = spec(10.0);
/// `gi.DiffuseIndirect.CardInterpolateInfluenceRadius`.
pub const CARD_INTERPOLATE_INFLUENCE_RADIUS: f32 = spec(10.0);
/// `gi.TraceMeshSDFs.TraceDistance`: oltre, solo il global SDF.
pub const MESH_SDF_TRACE_DISTANCE: f32 = spec(180.0);
/// `gi.DiffuseIndirect.CardTraceEndDistanceFromCamera`: profondità del cull grid.
pub const CARD_TRACE_END_DISTANCE_FROM_CAMERA: f32 = spec(4000.0);
/// Half-extent della prima clipmap del global SDF (`gi.Scene.GlobalSDF.ClipmapExtent`).
pub const GLOBAL_SDF_CLIPMAP_EXTENT: f32 = spec(2500.0);
/// Distanza massima dei raggi di default (post-process `MaxTraceDistance`).
pub const MAX_TRACE_DISTANCE: f32 = spec(20000.0);
/// Raggio sotto cui un oggetto non entra nel cull grid (se non emissivo).
pub const MIN_OBJECT_RADIUS: f32 = spec(30.0);
/// Distanza oltre cui le card finiscono nei bucket successivi al primo.
pub const CARD_DISTANCE_BUCKET_START: f32 = spec(1000.0);
/// `gi.Scene.Lighting.MaxDistanceFromFrustumToPrioritize`.
pub const LIGHTING_FRUSTUM_PRIORITY_DISTANCE: f32 = spec(500.0);
/// Distanza alla quale il sky leaking è pieno (post-process).
pub const FULL_SKYLIGHT_LEAKING_DISTANCE: f32 = spec(1000.0);
/// Voxel della generazione delle card (`build`, cap. 02).
pub const CARD_BUILD_VOXEL: f32 = spec(10.0);

/// Numero di bucket di distanza per la priorità delle card (cap. 01 §1.2).
pub const DISTANCE_BUCKETS: u32 = 16;

/// Il bucket di distanza di una mesh card: `min(floor(log2(max(1, d - 1000))), 15)` in
/// unità della specifica, quindi con `d` in metri convertito prima in centimetri.
pub fn distance_bucket(distance_m: f32) -> u32 {
    let d_spec = distance_m * SPEC_UNITS_PER_METER;
    let x = (d_spec - CARD_DISTANCE_BUCKET_START * SPEC_UNITS_PER_METER).max(1.0);
    (x.log2().floor() as u32).min(DISTANCE_BUCKETS - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_units_are_centimeters() {
        assert_eq!(SURFACE_BIAS, 0.05);
        assert_eq!(MESH_SDF_TRACE_DISTANCE, 1.8);
        assert_eq!(GLOBAL_SDF_CLIPMAP_EXTENT, 25.0);
        assert_eq!(MAX_TRACE_DISTANCE, 200.0);
    }

    #[test]
    fn distance_bucket_matches_spec_formula() {
        // Entro ~10 m dalla camera: bucket 0.
        assert_eq!(distance_bucket(0.0), 0);
        assert_eq!(distance_bucket(10.0), 0);
        // 10 m + 2 cm → log2(2) = 1.
        assert_eq!(distance_bucket(10.02), 1);
        // Lontanissimo: l'ultimo bucket.
        assert_eq!(distance_bucket(1.0e6), 15);
    }
}
