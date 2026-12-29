//! The AI control API (`ai.*`, `docs/ai.md`): the queries as files, their answers from a
//! place of the level, and what the agents of the running game know and do.

use std::sync::Arc;

use crate::control::{Step, client};
use crate::i18n::trf;
use crate::project::ProjectState;
use crate::session::Session;
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::App;
use oxide_protocol::ai::{AiQuery, DebugAsk, QueryResult, QueryRun, methods as game};
use oxide_protocol::editor_control::methods;
use serde_json::{Value, json};

/// The candidates in an answer, unless `limit` says otherwise.
const LISTED: usize = 10;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let result = match method {
        methods::AI_QUERY_GET => (|| {
            let path = text(params, "path")?;
            let query = read_query(path, cx)?;
            Ok(Step::Done(json!({ "path": path, "query": query, "text": query.to_ron() })))
        })(),
        methods::AI_QUERY_SET => (|| {
            let path = text(params, "path")?;
            let query = given_query(params.get("query").context("`query`: the query, as RON text or as JSON")?)?;
            write_query(path, &query, cx)?;
            Ok(Step::Done(json!({ "path": path, "query": query })))
        })(),
        methods::AI_QUERY_RUN => query_run(params, cx),
        methods::AI_DEBUG => (|| {
            let ask: DebugAsk = serde_json::from_value(params.clone())?;
            let client = client(cx)?;
            Ok(ask_game(move || client.call(game::DEBUG, Some(serde_json::to_value(ask)?))))
        })(),
        _ => return None,
    };
    Some(result)
}

fn ask_game(work: impl FnOnce() -> Result<Value> + Send + 'static) -> Step {
    Step::Offload { work: Box::new(work), after: None }
}

fn text<'a>(params: &'a Value, name: &str) -> Result<&'a str> {
    params.get(name).and_then(Value::as_str).with_context(|| format!("`{name}`"))
}

fn given_query(value: &Value) -> Result<AiQuery> {
    let query = match value {
        Value::String(text) => AiQuery::from_ron(text).map_err(|error| anyhow!(error))?,
        other => serde_json::from_value(other.clone())?,
    };
    query.check().map_err(|error| anyhow!(error))?;
    Ok(query)
}

fn query_run(params: &Value, cx: &App) -> Result<Step> {
    let path = params.get("path").and_then(Value::as_str).unwrap_or_default().to_owned();
    let query = match params.get("query").filter(|query| !query.is_null()) {
        Some(query) => given_query(query)?,
        None if path.is_empty() => bail!("`path` of a .oxquery, or `query`"),
        None => read_query(&path, cx)?,
    };
    let number = |name: &str| params.get(name).and_then(Value::as_u64);
    let at = params.get("at").filter(|at| !at.is_null()).map(|at| serde_json::from_value(at.clone()).context("`at`: [x, y, z]")).transpose()?;
    // Without anybody who asks it is the selected object.
    let entity = number("entity").or_else(|| Session::global(cx).read(cx).selection.last().copied().filter(|_| at.is_none()));
    let limit = number("limit").map_or(LISTED, |limit| limit as usize);
    let run = QueryRun { path, query: query.to_ron(), entity, at, target: number("target") };
    let client = client(cx)?;
    Ok(ask_game(move || {
        let mut result: QueryResult = serde_json::from_value(client.call(game::QUERY_RUN, Some(serde_json::to_value(run)?))?)?;
        let (count, good) = (result.candidates.len(), result.candidates.iter().filter(|candidate| candidate.score.is_some()).count());
        let picked = result.picked.and_then(|index| result.candidates.get(index as usize)).cloned();
        result.candidates.sort_by(|a, b| b.score.unwrap_or(-1.).total_cmp(&a.score.unwrap_or(-1.)));
        result.candidates.truncate(limit);
        Ok(json!({
            "picked": picked, "good": good, "count": count, "candidates": result.candidates, "tests": result.tests,
            "problem": result.problem, "ms": f64::from(result.micros) / 1000., "rays": result.rays, "paths": result.paths,
        }))
    }))
}

pub fn read_query(path: &str, cx: &App) -> Result<AiQuery> {
    let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir()).context("no project is open")?;
    let text = std::fs::read_to_string(content.join(path)).with_context(|| format!("cannot read {path}"))?;
    AiQuery::from_ron(&text).map_err(|error| anyhow!(error)).with_context(|| path.to_owned())
}

/// Writes the file; the running game reads it again by itself.
pub fn write_query(path: &str, query: &AiQuery, cx: &mut App) -> Result<()> {
    if !path.ends_with(oxide_protocol::ai::QUERY_EXTENSION) {
        bail!("{path} is not a .{}", oxide_protocol::ai::QUERY_EXTENSION);
    }
    let file = crate::asset_actions::open(cx)?.join(path);
    let is_new = !file.exists();
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, query.to_ron() + "\n")?;
    if is_new {
        ProjectState::global(cx).update(cx, |state, cx| state.import_all(trf("New {path}", &[("path", &path)]), cx));
    }
    Ok(())
}

/// Puts a Query Tester with the query in the middle of the viewport.
pub fn add_tester(path: &str, cx: &mut App) {
    let path = path.to_owned();
    Session::global(cx).update(cx, |session, cx| session.spawn_asset(path, Some(crate::session::Spot::Viewport([0.5, 0.5])), None, cx));
}

/// What the game says of its agents.
pub fn debug(client: &Arc<crate::brp::BrpClient>, ask: DebugAsk) -> Result<oxide_protocol::ai::DebugAnswer> {
    Ok(serde_json::from_value(client.call(game::DEBUG, Some(serde_json::to_value(ask)?))?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_given_as_text_or_as_json() {
        let query = AiQuery::example();
        assert_eq!(given_query(&json!(query.to_ron())).unwrap(), query);
        assert_eq!(given_query(&serde_json::to_value(&query).unwrap()).unwrap(), query);
        assert!(given_query(&json!({ "generators": [{ "Grid": { "around": "Asker", "half_size": 900.0, "spacing": 0.5 } }] })).is_err());
        assert!(given_query(&json!("(nothing: 3)")).is_err());
    }
}
