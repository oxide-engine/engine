//! Le modifiche a una macchina a stati (`.oxanim`) fatte dall'interfaccia:
//! creare, rinominare e cancellare stati, transizioni e parametri tenendo
//! coerenti i riferimenti. Solo dati, niente interfaccia.

use oxide_protocol::animation::{ANY_STATE, AnimGraphDef, ClipDef, Condition, LayerDef, Motion, ParamDef, ParamValue, StateDef, Test, TransitionDef};

/// `base`, o `base 2`, `base 3`… se il nome è già preso.
fn unique<'a>(base: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    if !taken.clone().any(|name| name == base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} {n}")).find(|name| !taken.clone().any(|t| t == name)).expect("the series is infinite")
}

/// Una macchina a stati nuova per un personaggio: tutte le sue animazioni, e
/// uno stato che mostra la prima.
pub fn new_graph(character: &str, animations: &[String]) -> anyhow::Result<String> {
    let mut def = AnimGraphDef {
        model: character.to_owned(),
        clips: animations.iter().map(|name| ClipDef { name: name.clone(), source: format!("{character}#{name}"), ..Default::default() }).collect(),
        layers: vec![LayerDef { name: "Base".into(), ..Default::default() }],
        ..Default::default()
    };
    let state = add_state(&mut def, 0);
    if let Some(first) = animations.first() {
        rename_state(&mut def, 0, state, first).map_err(anyhow::Error::msg)?;
    }
    super::anim_document::to_ron(&def).map_err(anyhow::Error::msg)
}

/// Il test sensato per un parametro appena scelto in una condizione.
pub fn default_test(value: ParamValue) -> Test {
    match value {
        ParamValue::Float(_) => Test::Greater(0.5),
        ParamValue::Bool(_) => Test::IsTrue,
        ParamValue::Trigger => Test::Triggered,
    }
}

/// I test possibili per un parametro.
pub fn tests_for(value: ParamValue) -> Vec<Test> {
    match value {
        ParamValue::Float(_) => vec![Test::Greater(0.5), Test::Less(0.5)],
        ParamValue::Bool(_) => vec![Test::IsTrue, Test::IsFalse],
        ParamValue::Trigger => vec![Test::Triggered],
    }
}

// ---- Stati ------------------------------------------------------------------

/// Uno stato nuovo, con la prima clip del grafo. Il primo di un layer è lo
/// stato di partenza.
pub fn add_state(def: &mut AnimGraphDef, layer: usize) -> usize {
    let clip = def.clips.first().map(|clip| clip.name.clone()).unwrap_or_default();
    let layer = &mut def.layers[layer];
    let name = unique("New State", layer.states.iter().map(|state| state.name.as_str()));
    if layer.states.is_empty() {
        layer.default_state = name.clone();
    }
    layer.states.push(StateDef { name, motion: Motion::Clip(clip), ..Default::default() });
    layer.states.len() - 1
}

pub fn rename_state(def: &mut AnimGraphDef, layer: usize, state: usize, name: &str) -> Result<(), String> {
    let layer = &mut def.layers[layer];
    let name = name.trim();
    if name.is_empty() || name == ANY_STATE {
        return Err("A state needs a name.".into());
    }
    if layer.states.iter().enumerate().any(|(i, other)| i != state && other.name == name) {
        return Err(format!("A state named \"{name}\" already exists in this layer."));
    }
    let old = std::mem::replace(&mut layer.states[state].name, name.to_owned());
    if layer.default_state == old {
        layer.default_state = name.to_owned();
    }
    for transition in &mut layer.transitions {
        for end in [&mut transition.from, &mut transition.to] {
            if *end == old {
                *end = name.to_owned();
            }
        }
    }
    Ok(())
}

/// Toglie lo stato e le transizioni che lo toccano. L'ultimo non si toglie:
/// un layer senza stati non è valido.
pub fn remove_state(def: &mut AnimGraphDef, layer: usize, state: usize) -> Result<(), String> {
    let layer = &mut def.layers[layer];
    if layer.states.len() <= 1 {
        return Err("A layer needs at least one state.".into());
    }
    let name = layer.states.remove(state).name;
    layer.transitions.retain(|transition| transition.from != name && transition.to != name);
    if layer.default_state == name {
        layer.default_state = layer.states[0].name.clone();
    }
    Ok(())
}

// ---- Transizioni ------------------------------------------------------------

/// Una transizione dallo stato dato al successivo, alla fine della clip.
pub fn add_transition(def: &mut AnimGraphDef, layer: usize, from: Option<usize>) -> Result<usize, String> {
    let layer = &mut def.layers[layer];
    if layer.states.len() < 2 {
        return Err("A transition needs two states: add another one first.".into());
    }
    let from = from.unwrap_or(0).min(layer.states.len() - 1);
    let to = (from + 1) % layer.states.len();
    layer.transitions.push(TransitionDef {
        from: layer.states[from].name.clone(),
        to: layer.states[to].name.clone(),
        exit_time: Some(0.9),
        ..Default::default()
    });
    Ok(layer.transitions.len() - 1)
}

/// Toglie una condizione. Una transizione senza condizioni scatta a fine stato.
pub fn remove_condition(transition: &mut TransitionDef, condition: usize) {
    transition.when.remove(condition);
    ensure_fires(transition);
}

/// Una transizione senza condizioni né `exit_time` non è valida.
pub fn ensure_fires(transition: &mut TransitionDef) {
    if transition.when.is_empty() && transition.exit_time.is_none() {
        transition.exit_time = Some(0.9);
    }
}

// ---- Parametri --------------------------------------------------------------

pub fn add_param(def: &mut AnimGraphDef, value: ParamValue) -> usize {
    let name = unique(value.kind(), def.parameters.iter().map(|param| param.name.as_str()));
    def.parameters.push(ParamDef { name, default: value });
    def.parameters.len() - 1
}

pub fn rename_param(def: &mut AnimGraphDef, param: usize, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A parameter needs a name.".into());
    }
    if def.parameters.iter().enumerate().any(|(i, other)| i != param && other.name == name) {
        return Err(format!("A parameter named \"{name}\" already exists."));
    }
    let old = std::mem::replace(&mut def.parameters[param].name, name.to_owned());
    let fix = |text: &mut String| {
        if *text == old {
            *text = name.to_owned();
        }
    };
    for layer in &mut def.layers {
        fix(&mut layer.weight_param);
        for state in &mut layer.states {
            fix(&mut state.speed_param);
            match &mut state.motion {
                Motion::Clip(_) => {}
                Motion::BlendSpace1D { param, .. } => fix(param),
                Motion::BlendSpace2D { x, y, .. } => {
                    fix(x);
                    fix(y);
                }
            }
        }
        for condition in layer.transitions.iter_mut().flat_map(|transition| &mut transition.when) {
            fix(&mut condition.param);
        }
    }
    Ok(())
}

/// Toglie il parametro e le condizioni che lo usano. Se lo legge un blend
/// space si rifiuta: non c'è un valore sensato da mettere al suo posto.
pub fn remove_param(def: &mut AnimGraphDef, param: usize) -> Result<(), String> {
    let name = def.parameters[param].name.clone();
    for layer in &def.layers {
        if let Some(state) = layer.states.iter().find(|state| state.motion.params().contains(&name.as_str())) {
            return Err(format!("\"{name}\" drives the blend space of the state \"{}\".", state.name));
        }
    }
    def.parameters.remove(param);
    for layer in &mut def.layers {
        if layer.weight_param == name {
            layer.weight_param.clear();
        }
        for state in layer.states.iter_mut().filter(|state| state.speed_param == name) {
            state.speed_param.clear();
        }
        for transition in &mut layer.transitions {
            transition.when.retain(|condition| condition.param != name);
            ensure_fires(transition);
        }
    }
    Ok(())
}

pub fn condition_for(param: &ParamDef) -> Condition {
    Condition { param: param.name.clone(), test: default_test(param.default) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::animation::{ClipDef, LayerDef};

    fn graph() -> AnimGraphDef {
        let mut def = AnimGraphDef {
            clips: vec![ClipDef { name: "idle".into(), source: "a.glb#Idle".into(), ..Default::default() }],
            layers: vec![LayerDef { name: "Base".into(), ..Default::default() }],
            ..Default::default()
        };
        add_state(&mut def, 0);
        add_state(&mut def, 0);
        add_param(&mut def, ParamValue::Float(0.0));
        add_param(&mut def, ParamValue::Trigger);
        let t = add_transition(&mut def, 0, Some(0)).unwrap();
        let condition = condition_for(&def.parameters[1]);
        def.layers[0].transitions[t].when.push(condition);
        def
    }

    #[test]
    fn what_the_interface_creates_is_valid() {
        assert_eq!(graph().validate(), Vec::<String>::new());
    }

    #[test]
    fn renames_follow_the_references() {
        let mut def = graph();
        rename_state(&mut def, 0, 0, "Idle").unwrap();
        rename_param(&mut def, 1, "jump").unwrap();
        assert_eq!(def.layers[0].default_state, "Idle");
        assert_eq!(def.layers[0].transitions[0].from, "Idle");
        assert_eq!(def.layers[0].transitions[0].when[0].param, "jump");
        assert_eq!(def.validate(), Vec::<String>::new());
        assert!(rename_state(&mut def, 0, 1, "Idle").is_err());
        assert!(rename_param(&mut def, 0, "jump").is_err());
    }

    #[test]
    fn removals_leave_a_valid_graph() {
        let mut def = graph();
        def.layers[0].transitions[0].exit_time = None;
        remove_param(&mut def, 1).unwrap();
        assert_eq!(def.validate(), Vec::<String>::new());
        remove_state(&mut def, 0, 0).unwrap();
        assert!(def.layers[0].transitions.is_empty());
        assert_eq!(def.validate(), Vec::<String>::new());
        assert!(remove_state(&mut def, 0, 0).is_err());
    }

    #[test]
    fn a_parameter_used_by_a_blend_space_stays() {
        let mut def = graph();
        def.layers[0].states[0].motion = Motion::BlendSpace1D { param: "float".into(), points: vec![(0.0, "idle".into())] };
        assert!(remove_param(&mut def, 0).is_err());
        assert_eq!(def.parameters.len(), 2);
    }
}
