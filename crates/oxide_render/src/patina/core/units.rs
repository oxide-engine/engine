//! The distance constants of the specification, converted to metres.
//!
//! The specification is written in centimetres (the "units" of the engine the
//! description derives from); Bevy works in metres. All distances go through
//! here, so the conversion is in one place only and the test below checks it.

/// Centimetres of the specification per Oxide metre.
pub const SPEC_UNITS_PER_METER: f32 = 100.0;

/// Converts a distance of the specification (centimetres) to metres.
pub const fn spec(units: f32) -> f32 {
    units / SPEC_UNITS_PER_METER
}

/// `gi.DiffuseIndirect.SurfaceBias`: offset of the ray origin along the normal.
pub const SURFACE_BIAS: f32 = spec(5.0);
/// `gi.DiffuseIndirect.MinSampleRadius`.
pub const MIN_SAMPLE_RADIUS: f32 = spec(10.0);
/// `gi.DiffuseIndirect.CardInterpolateInfluenceRadius`.
pub const CARD_INTERPOLATE_INFLUENCE_RADIUS: f32 = spec(10.0);
/// `gi.TraceMeshSDFs.TraceDistance`: beyond it, only the global SDF.
pub const MESH_SDF_TRACE_DISTANCE: f32 = spec(180.0);
/// `gi.DiffuseIndirect.CardTraceEndDistanceFromCamera`: depth of the cull grid.
pub const CARD_TRACE_END_DISTANCE_FROM_CAMERA: f32 = spec(4000.0);
/// Half-extent of the first global SDF clipmap (`gi.Scene.GlobalSDF.ClipmapExtent`).
pub const GLOBAL_SDF_CLIPMAP_EXTENT: f32 = spec(2500.0);
/// Default maximum ray distance (post-process `MaxTraceDistance`).
pub const MAX_TRACE_DISTANCE: f32 = spec(20000.0);
/// Radius below which an object does not enter the cull grid (if not emissive).
pub const MIN_OBJECT_RADIUS: f32 = spec(30.0);
/// Distance beyond which cards end up in the buckets after the first.
pub const CARD_DISTANCE_BUCKET_START: f32 = spec(1000.0);
/// `gi.Scene.Lighting.MaxDistanceFromFrustumToPrioritize`.
pub const LIGHTING_FRUSTUM_PRIORITY_DISTANCE: f32 = spec(500.0);
/// Distance at which sky leaking is full (post-process).
pub const FULL_SKYLIGHT_LEAKING_DISTANCE: f32 = spec(1000.0);
/// Voxel of the card generation (`build`, ch. 02).
pub const CARD_BUILD_VOXEL: f32 = spec(10.0);

/// Number of distance buckets for the card priority (ch. 01 §1.2).
pub const DISTANCE_BUCKETS: u32 = 16;

/// The distance bucket of a mesh card: `min(floor(log2(max(1, d - 1000))), 15)` in
/// units of the specification, so with `d` in metres converted to centimetres first.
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
        // Within ~10 m of the camera: bucket 0.
        assert_eq!(distance_bucket(0.0), 0);
        assert_eq!(distance_bucket(10.0), 0);
        // 10 m + 2 cm → log2(2) = 1.
        assert_eq!(distance_bucket(10.02), 1);
        // Very far away: the last bucket.
        assert_eq!(distance_bucket(1.0e6), 15);
    }
}
