//! Placement shortcuts, as in Unreal's material editor: hold a key and click
//! on empty graph to place a node there (S and click: a Scalar Parameter).
//! The keys of Unreal that the graph already uses alone (C comment, F frame)
//! keep that use.

/// The key and the node it places.
pub const KEYS: &[(char, &str)] = &[
    ('1', "constant"),
    ('2', "constant2"),
    ('3', "constant3"),
    ('4', "constant4"),
    ('A', "add"),
    ('B', "parallax"),
    ('D', "divide"),
    ('E', "power"),
    ('L', "lerp"),
    ('M', "multiply"),
    ('N', "normalize"),
    ('O', "one_minus"),
    ('P', "panner"),
    ('R', "reflect"),
    ('S', "scalar_parameter"),
    ('T', "texture_sample"),
    ('U', "tex_coord"),
    // Unreal's Vector Parameter is a colour with alpha: ours is Color Parameter.
    ('V', "color_parameter"),
];

/// The key that places nodes of `kind`, if any.
pub fn key_for(kind: &str) -> Option<char> {
    KEYS.iter().find(|(_, placed)| *placed == kind).map(|(key, _)| *key)
}

/// The node a key places (`s` or `S`).
pub fn kind_for(key: &str) -> Option<&'static str> {
    let mut chars = key.chars();
    let (Some(key), None) = (chars.next(), chars.next()) else { return None };
    let key = key.to_ascii_uppercase();
    KEYS.iter().find(|(placed, _)| *placed == key).map(|(_, kind)| *kind)
}

/// The node of the placement key held right now, if one is.
pub fn held() -> Option<&'static str> {
    KEYS.iter().find(|(key, _)| crate::win32::key_down(*key)).map(|(_, kind)| *kind)
}

/// "S + Click" for the tooltips and the node list.
pub fn hint(kind: &str) -> Option<String> {
    key_for(kind).map(|key| format!("{key} + Click"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::nodes;

    #[test]
    fn every_key_places_a_known_node_once() {
        assert!(KEYS.iter().all(|(_, kind)| nodes::find(kind).is_some()));
        for (index, (key, _)) in KEYS.iter().enumerate() {
            assert!(!KEYS[..index].iter().any(|(other, _)| other == key), "{key} is used twice");
            // The keys the graph already uses alone stay theirs.
            assert!(!['C', 'F'].contains(key));
        }
        assert_eq!(kind_for("s"), Some("scalar_parameter"));
        assert_eq!(kind_for("M"), Some("multiply"));
        assert_eq!(kind_for("mm"), None);
        assert_eq!(hint("panner").as_deref(), Some("P + Click"));
    }
}
