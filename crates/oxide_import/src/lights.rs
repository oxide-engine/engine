//! Accorpamento delle luci puntiformi di un glTF.
//!
//! Le 10 000 candele di New Sponza hanno una luce ciascuna: il forward
//! clustered di Bevy non regge (5–9 FPS), mentre la geometria da sola gira a
//! ~100. Se un glTF ha più luci puntiformi del budget, le raggruppiamo in una
//! griglia: ogni cella diventa una luce sola, nel baricentro pesato
//! dall'intensità, con intensità sommata e colore medio. Da lontano è la stessa
//! energia nello stesso posto; da vicino si perde il dettaglio delle singole
//! fiammelle, che per luci da 1 cd è poco visibile. La cella parte da 0,5 m e
//! raddoppia finché le luci stanno nel budget.

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// Risultato dell'accorpamento, per il resoconto dell'import.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LightMerge {
    pub before: usize,
    pub after: usize,
    /// Lato della cella usata, in metri.
    pub cell: f64,
}

/// Matrice 4×4 in colonne, come in glTF.
type Mat4 = [f64; 16];

const IDENTITY: Mat4 = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
        }
    }
    out
}

fn local_matrix(node: &Value) -> Mat4 {
    let floats = |key: &str| -> Option<Vec<f64>> {
        node[key].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect())
    };
    if let Some(m) = floats("matrix").filter(|m| m.len() == 16) {
        return m.try_into().unwrap();
    }
    let t = floats("translation").unwrap_or_else(|| vec![0.0; 3]);
    let r = floats("rotation").unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
    let s = floats("scale").unwrap_or_else(|| vec![1.0; 3]);
    let (x, y, z, w) = (r[0], r[1], r[2], r[3]);
    // Rotazione da quaternione, colonne scalate.
    let rot = [
        1. - 2. * (y * y + z * z), 2. * (x * y + z * w), 2. * (x * z - y * w),
        2. * (x * y - z * w), 1. - 2. * (x * x + z * z), 2. * (y * z + x * w),
        2. * (x * z + y * w), 2. * (y * z - x * w), 1. - 2. * (x * x + y * y),
    ];
    [
        rot[0] * s[0], rot[1] * s[0], rot[2] * s[0], 0.,
        rot[3] * s[1], rot[4] * s[1], rot[5] * s[1], 0.,
        rot[6] * s[2], rot[7] * s[2], rot[8] * s[2], 0.,
        t[0], t[1], t[2], 1.,
    ]
}

/// Luce puntiforme trovata nella scena, in coordinate mondo.
struct Found {
    node: usize,
    position: [f64; 3],
    intensity: f64,
    color: [f64; 3],
}

/// Accorpa le luci puntiformi se sono più di `budget`. Restituisce `None` se
/// non serve. Le luci spot e direzionali non vengono toccate.
pub fn merge_point_lights(doc: &mut Value, budget: usize, min_lux: f64) -> Option<LightMerge> {
    let lights = doc["extensions"]["KHR_lights_punctual"]["lights"].as_array()?.clone();
    let nodes = doc["nodes"].as_array()?.clone();
    let scene_index = doc["scene"].as_u64().unwrap_or(0) as usize;
    let roots: Vec<usize> = doc["scenes"][scene_index]["nodes"]
        .as_array()?
        .iter()
        .filter_map(|n| n.as_u64().map(|n| n as usize))
        .collect();

    // Visita della gerarchia della scena di default con le matrici mondo.
    let mut found = Vec::new();
    let mut stack: Vec<(usize, Mat4)> = roots.iter().map(|&n| (n, IDENTITY)).collect();
    while let Some((index, parent)) = stack.pop() {
        let Some(node) = nodes.get(index) else { continue };
        let world = mul(&parent, &local_matrix(node));
        if let Some(light) = node["extensions"]["KHR_lights_punctual"]["light"].as_u64()
            && let Some(def) = lights.get(light as usize)
            && def["type"] == "point"
        {
            let intensity = def["intensity"].as_f64().unwrap_or(1.0);
            let c = def["color"].as_array();
            let channel = |i: usize| c.and_then(|c| c.get(i)?.as_f64()).unwrap_or(1.0);
            if intensity > 0.0 {
                found.push(Found {
                    node: index,
                    position: [world[12], world[13], world[14]],
                    intensity,
                    color: [channel(0), channel(1), channel(2)],
                });
            }
        }
        for child in node["children"].as_array().into_iter().flatten() {
            if let Some(child) = child.as_u64() {
                stack.push((child as usize, world));
            }
        }
    }
    if found.len() <= budget {
        return None;
    }

    let mut cell = 0.5;
    let clusters = loop {
        let mut clusters: BTreeMap<[i64; 3], Vec<&Found>> = BTreeMap::new();
        for light in &found {
            let key = light.position.map(|p| (p / cell).floor() as i64);
            clusters.entry(key).or_default().push(light);
        }
        if clusters.len() <= budget {
            break clusters;
        }
        cell *= 2.0;
    };

    // Le luci originali restano definite ma non più usate da nessun nodo.
    let first_light = lights.len();
    let mut new_lights = Vec::new();
    let mut new_nodes = Vec::new();
    for (i, members) in clusters.values().enumerate() {
        let total: f64 = members.iter().map(|l| l.intensity).sum();
        let weighted = |f: &dyn Fn(&Found) -> [f64; 3]| -> [f64; 3] {
            let mut acc = [0.0; 3];
            for l in members {
                let v = f(l);
                for k in 0..3 {
                    acc[k] += v[k] * l.intensity / total;
                }
            }
            acc
        };
        let position = weighted(&|l| l.position);
        let color = weighted(&|l| l.color);
        new_lights.push(json!({
            "type": "point",
            "name": format!("oxide_cluster_{i}"),
            "intensity": total,
            "color": color,
            "range": (total / min_lux).sqrt().clamp(0.25, 100.0),
        }));
        new_nodes.push(json!({
            "name": format!("oxide_light_cluster_{i}"),
            "translation": position,
            "extensions": {"KHR_lights_punctual": {"light": first_light + i}},
        }));
    }

    let nodes = doc["nodes"].as_array_mut().unwrap();
    for light in &found {
        if let Some(ext) = nodes[light.node]["extensions"].as_object_mut() {
            ext.remove("KHR_lights_punctual");
        }
    }
    // I nodi che portavano solo la luce restano nel file ma escono dalla
    // gerarchia: altrimenti diventerebbero 10 000 entità vuote nel mondo.
    let empty: std::collections::HashSet<usize> = found
        .iter()
        .map(|l| l.node)
        .filter(|&n| {
            let node = &nodes[n];
            node.get("mesh").is_none()
                && node.get("camera").is_none()
                && node.get("skin").is_none()
                && node["children"].as_array().is_none_or(|c| c.is_empty())
                && node["extensions"].as_object().is_none_or(|e| e.is_empty())
        })
        .collect();
    for node in nodes.iter_mut() {
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            children.retain(|c| c.as_u64().is_none_or(|c| !empty.contains(&(c as usize))));
        }
    }
    let scene_nodes = doc["scenes"][scene_index]["nodes"].as_array_mut().unwrap();
    scene_nodes.retain(|c| c.as_u64().is_none_or(|c| !empty.contains(&(c as usize))));
    let nodes = doc["nodes"].as_array_mut().unwrap();
    let first_node = nodes.len();
    let added = new_nodes.len();
    nodes.extend(new_nodes);
    doc["extensions"]["KHR_lights_punctual"]["lights"]
        .as_array_mut()
        .unwrap()
        .extend(new_lights);
    let scene_nodes = doc["scenes"][scene_index]["nodes"].as_array_mut().unwrap();
    scene_nodes.extend((first_node..first_node + added).map(|n| json!(n)));

    Some(LightMerge { before: found.len(), after: added, cell })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with_lights(n: usize) -> Value {
        let mut nodes = vec![json!({
            "name": "radice",
            // Rotazione di -90° attorno a X come nel glTF delle candele: (x, y, z) → (x, z, -y).
            "rotation": [-std::f64::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f64::consts::FRAC_1_SQRT_2],
            "children": (1..=n).collect::<Vec<_>>(),
        })];
        for i in 0..n {
            nodes.push(json!({
                "translation": [i as f64 * 0.01, 0.0, 2.0],
                "extensions": {"KHR_lights_punctual": {"light": 0}},
            }));
        }
        json!({
            "scene": 0,
            "scenes": [{"nodes": [0]}],
            "nodes": nodes,
            "extensions": {"KHR_lights_punctual": {"lights": [{"type": "point", "intensity": 1.0, "color": [1.0, 0.5, 0.0]}]}},
        })
    }

    #[test]
    fn sotto_il_budget_non_cambia_nulla() {
        let mut doc = doc_with_lights(3);
        let before = doc.clone();
        assert_eq!(merge_point_lights(&mut doc, 4, 0.1), None);
        assert_eq!(doc, before);
    }

    #[test]
    fn accorpa_nel_baricentro_con_intensita_sommata() {
        // 40 luci in fila lungo X fra 0 e 0,39 m: con cella 0,5 m diventano una.
        let mut doc = doc_with_lights(40);
        let merge = merge_point_lights(&mut doc, 1, 0.1).unwrap();
        assert_eq!(merge, LightMerge { before: 40, after: 1, cell: 0.5 });
        let lights = doc["extensions"]["KHR_lights_punctual"]["lights"].as_array().unwrap();
        let cluster = &lights[1];
        assert_eq!(cluster["intensity"], 40.0);
        assert!((cluster["range"].as_f64().unwrap() - 20.0).abs() < 1e-9);
        let node = doc["nodes"].as_array().unwrap().last().unwrap().clone();
        let t: Vec<f64> = node["translation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        // Baricentro x = 0,195; la rotazione porta z = 2 in y = 2.
        assert!((t[0] - 0.195).abs() < 1e-9 && (t[1] - 2.0).abs() < 1e-9 && t[2].abs() < 1e-9, "{t:?}");
        assert_eq!(doc["scenes"][0]["nodes"].as_array().unwrap().len(), 2);
        assert!(doc["nodes"][1]["extensions"].get("KHR_lights_punctual").is_none());
        // I nodi rimasti vuoti escono dalla gerarchia.
        assert!(doc["nodes"][0]["children"].as_array().unwrap().is_empty());
    }
}
