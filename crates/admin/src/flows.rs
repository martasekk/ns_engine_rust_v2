//! The operator's Flows page: list, read, check and save flows. A flow holds no code and no URLs,
//! so the worst a bad save does is narrow one bot's tools.

use nschannel_http::http::{Request, Response};
use nscore::flow::{FlowDef, FlowError, FlowSet, Guard, CLOSING, GENERAL, REST};

use crate::flowlib;

/// The flow endpoints, or None when the request is not one of them. Called after the token check,
/// on the blocking pool (C1b): it reads and writes flow files with `std::fs`.
pub(super) fn route(admin: &super::Admin, request: &Request) -> Option<Response> {
    let path = request.path();
    let method = request.method.as_str();
    let ours = path == "/api/flows" || path.starts_with("/api/flows/");
    if !ours && path != "/api/validate-flow" {
        return None;
    }
    // A bot's own flows, or the shared library (`?bot=`, S5d).
    let bot = request.query("bot");
    let root_buf = if ours {
        match super::flow_root(admin, request) {
            Ok(root) => root,
            Err(refused) => return Some(refused),
        }
    } else {
        admin.root.clone()
    };
    let root = root_buf.as_path();
    match (method, path) {
        ("GET", "/api/flows") => {
            // With `?off=1`, also `off`: the flows kept but not run (FS-6), so the page can count the
            // others. Asked for, rather than always sent, so the list's shape stays what it was.
            let with_off = request.query("off").is_some();
            // S5o: the default flow (the bot's `flow`, else config.toml's `[library] flow`) and
            // what is worth warning about it, with or without `?off=1`.
            let config = super::config_toml(&admin.root);
            let default = super::default_flow(&config, bot.as_deref());
            let warning = bot
                .as_deref()
                .and_then(|b| super::flow_warning(&admin.root, &config, b));
            // Page plan 3h: the shared flows bots run, with the bots that run each, in both lists:
            // a bot's editor shows its default read-only when it is one, Shared's names the users.
            let used_by = shared_users(&admin.root, &config);
            // Added only when there is one, so the list's shape stays what it was without.
            let extras = |mut body: serde_json::Value| {
                if let Some(default) = &default {
                    body["default"] = serde_json::json!(default);
                }
                if let Some(warning) = &warning {
                    body["warning"] = serde_json::json!(warning);
                }
                if !used_by.is_empty() {
                    body["used_by"] = serde_json::json!(used_by);
                }
                body
            };
            return Some(match flowlib::list(root) {
                Ok(flows) if with_off => match flowlib::switched_off(root) {
                    Ok(off) => Response::json(
                        200,
                        &extras(serde_json::json!({ "flows": flows, "off": off })),
                    ),
                    Err(e) => server_error(e),
                },
                Ok(flows) => Response::json(200, &extras(serde_json::json!({ "flows": flows }))),
                Err(e) => server_error(e),
            });
        }
        ("POST", "/api/validate-flow") => {
            return Some(
                match serde_json::from_slice::<serde_json::Value>(&request.body) {
                    Ok(body) => {
                        let report = check_flow(&body);
                        Response::json(
                            200,
                            &serde_json::json!({
                                "ok": report.errors.is_empty(),
                                "errors": report.errors,
                                "warnings": report.warnings,
                            }),
                        )
                    }
                    Err(e) => super::bad_request(format!("the body is not JSON: {e}")),
                },
            );
        }
        _ => {}
    }
    let segments: Vec<&str> = path.strip_prefix("/api/flows/")?.split('/').collect();
    let shape = matches!(
        (method, segments.as_slice()),
        ("GET", [_]) | ("POST", [_]) | ("GET", [_, "versions"]) | ("DELETE", [_, "versions", _])
    );
    if !shape {
        return Some(Response::refused(404));
    }
    let id = segments[0];
    if !crate::bots::valid_library_name(id) {
        return Some(super::bad_request(format!(
            "{id:?} is not a usable flow name: letters, digits, - and _ only"
        )));
    }
    Some(match (method, segments.as_slice()) {
        ("GET", [_]) => get_flow(root, id, request),
        ("POST", [_]) => {
            // S5o (owner's answer c): the first flow saved into an empty bot folder becomes the
            // bot's default, when it has none, own or inherited, and is not switched off.
            let was_empty = flowlib::list(root).is_ok_and(|flows| flows.is_empty());
            // C1b: the version check and the write under the save lock, so two saves of one flow
            // cannot both pass the check. Released before `make_default`, which takes it itself.
            let mut saved = {
                let _saving = admin.save_lock();
                save_flow(
                    root,
                    id,
                    bot.as_deref().map(|b| (b, admin.root.as_path())),
                    super::try_chat::rest_flow(&admin.root, bot.as_deref()),
                    &request.body,
                )
            };
            if let (Some(bot), true, 200) = (bot.as_deref(), was_empty, saved.status) {
                let config = super::config_toml(&admin.root);
                let off =
                    flowlib::load(root, id, None).is_ok_and(|f| f.is_some_and(|f| f.disabled));
                if super::default_flow(&config, Some(bot)).is_none() && !off {
                    // A default set since the check above stays, and the reply says nothing,
                    // as for a second flow.
                    let said = match admin.make_default(bot, id) {
                        Ok(super::Defaulted::Made) => Some(format!(
                            "{id} is now {bot}'s default flow, the one ns-app runs"
                        )),
                        Ok(super::Defaulted::Kept(_)) => None,
                        Err(e) => Some(format!("saved, but not made {bot}'s default: {e}")),
                    };
                    if let (Some(said), Ok(mut body)) = (
                        said,
                        serde_json::from_slice::<serde_json::Value>(&saved.body),
                    ) {
                        body["default"] = serde_json::json!(said);
                        saved = Response::json(200, &body);
                    }
                }
            }
            saved
        }
        ("GET", [_, _]) => match flowlib::versions(root, id) {
            Ok(versions) => Response::json(200, &serde_json::json!({ "versions": versions })),
            Err(e) => server_error(e),
        },
        ("DELETE", [_, _, n]) => {
            let _saving = admin.save_lock();
            delete_version(root, id, n)
        }
        _ => Response::refused(404),
    })
}

/// Page plan 3h: each shared flow a bot runs as its default, with those bots in config.toml's
/// order. A bot runs the shared one when its default (its `flow`, else `[library] flow`) is in the
/// library and its own folder keeps no flow of that name, which would stand in for it (S5c).
fn shared_users(
    root: &std::path::Path,
    config: &crate::config::AppConfig,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let has =
        |dir: &std::path::Path, id: &str| flowlib::versions(dir, id).is_ok_and(|v| !v.is_empty());
    let mut users: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for entry in &config.bots {
        // An id or a flow name written by hand that is no usable name never becomes a path.
        if !crate::bots::valid_library_name(&entry.id) {
            continue;
        }
        let Some(flow) = super::default_flow(config, Some(&entry.id)) else {
            continue;
        };
        let own = crate::bots::bot_flow_root(root, &entry.id);
        if has(root, &flow) && !has(&own, &flow) {
            users.entry(flow).or_default().push(entry.id.clone());
        }
    }
    users
}

fn server_error(e: String) -> Response {
    Response::json(500, &serde_json::json!({ "error": e }))
}

/// `?version=N` is optional; present but not a whole number is a bad request.
fn get_flow(root: &std::path::Path, id: &str, request: &Request) -> Response {
    let version = match request.query("version") {
        None => None,
        Some(v) => match v.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => return super::bad_request(format!("version {v:?} is not a whole number")),
        },
    };
    match flowlib::load(root, id, version) {
        Ok(Some(flow)) => match serde_json::to_value(&flow) {
            Ok(value) => Response::json(200, &value),
            Err(e) => server_error(e.to_string()),
        },
        Ok(None) => {
            let error = match version {
                Some(v) => format!("no version {v} of flow {id}"),
                None => format!("no flow named {id}"),
            };
            Response::json(404, &serde_json::json!({ "error": error }))
        }
        Err(e) => server_error(e),
    }
}

/// Mirrors the old engine's save: check, match the path id, then demand a version bump.
fn save_flow(
    root: &std::path::Path,
    id: &str,
    // The bot whose folder `root` is, and the shared library's root beside it.
    bot: Option<(&str, &std::path::Path)>,
    rest: Option<String>,
    body: &[u8],
) -> Response {
    let value: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return super::bad_request(format!("the body is not JSON: {e}")),
    };
    let report = check_flow(&value);
    if !report.errors.is_empty() {
        return Response::json(
            422,
            &serde_json::json!({ "errors": report.errors, "warnings": report.warnings }),
        );
    }
    // check_flow has already proved this deserializes; the error arm is only a guard.
    let flow: FlowDef = match serde_json::from_value(value) {
        Ok(f) => f,
        Err(e) => {
            return Response::json(
                422,
                &serde_json::json!({ "errors": [e.to_string()], "warnings": report.warnings }),
            )
        }
    };
    if flow.id != id {
        return Response::json(
            422,
            &serde_json::json!({
                "errors": [format!("body id `{}` does not match path id `{id}`", flow.id)],
                "warnings": report.warnings,
            }),
        );
    }
    let latest = match flowlib::versions(root, id) {
        Ok(versions) => versions.into_iter().max(),
        Err(e) => return server_error(e),
    };
    if let Some(max) = latest {
        if flow.version <= max {
            return Response::json(
                409,
                &serde_json::json!({
                    "error": format!(
                        "version {} is not above the stored latest {max}; a save must bump the version, so an old version is never rewritten",
                        flow.version
                    ),
                    "latest_version": max,
                }),
            );
        }
    }
    if let Err(e) = flowlib::put(root, &flow) {
        return server_error(e);
    }
    let mut warnings = report.warnings;
    let note = match bot {
        None => "saved; restart ns-app for bots running this flow to pick it up".to_string(),
        Some((bot, library)) => {
            // S5c: a bot's own flow is read before the shared one of that name, so saving one
            // here changes what this bot runs wherever it names that flow. Said at the save.
            if flowlib::versions(library, id).is_ok_and(|v| !v.is_empty()) {
                warnings.push(format!(
                    "{bot}'s own flow {id} now stands in for the shared flow {id}: wherever {bot} \
                     names {id}, it runs this one"
                ));
            }
            warnings.extend(graph_warnings(root, rest));
            format!("saved; restart ns-app for {bot} to pick it up")
        }
    };
    Response::json(
        200,
        &serde_json::json!({
            "saved": { "id": flow.id, "version": flow.version },
            "warnings": warnings,
            "note": note,
        }),
    )
}

/// What is worth saying about the bot's flows as a graph after a save (flow handoffs plan):
/// `FlowSet::warnings` (an edge to a flow that is missing or switched off, a forget of a role the
/// target lacks, a rest flow that is not there), and each edge of a cycle on which no edge forgets
/// anything, since every flow on it will find the details it asked for still filled when the
/// conversation comes round again. A bot whose flows do not load says nothing here; the save
/// itself already succeeded.
fn graph_warnings(root: &std::path::Path, rest: Option<String>) -> Vec<String> {
    let Ok(listed) = flowlib::list(root) else {
        return Vec::new();
    };
    let flows: Vec<FlowDef> = listed
        .iter()
        .filter_map(|s| flowlib::load(root, &s.id, None).ok().flatten())
        .collect();
    let Ok(set) = FlowSet::new(flows) else {
        return Vec::new();
    };
    let set = set.with_rest(rest);
    let mut out: Vec<String> = set.warnings().iter().map(|w| w.to_string()).collect();
    for from in set.ids() {
        let Some(flow) = set.get(from) else { continue };
        for action in &flow.actions {
            for edge in &action.then {
                let to = if edge.to == REST {
                    match set.rest() {
                        Some(r) => r.id.as_str(),
                        None => continue,
                    }
                } else {
                    edge.to.as_str()
                };
                if edge.forget.is_empty()
                    && to != from
                    && reaches_forgetting_nothing(&set, to, from)
                {
                    out.push(format!(
                        "flow {from}, action {}: leads to {to}, and {to} leads back to {from} with no \
                         edge on the way forgetting a detail, so each flow on that loop will find \
                         every detail it asked for still filled and may act again at once; list the \
                         details to ask again in \"forget\" on the edge that goes back",
                        action.name
                    ));
                }
            }
        }
    }
    out
}

/// Whether some chain of edges that forget nothing leads from flow `from` to flow `to` (an edge to
/// `rest` leads to the rest flow).
fn reaches_forgetting_nothing(set: &FlowSet, from: &str, to: &str) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = vec![from.to_string()];
    while let Some(at) = todo.pop() {
        if at == to {
            return true;
        }
        if !seen.insert(at.clone()) {
            continue;
        }
        let Some(flow) = set.get(&at) else { continue };
        let edges = flow.actions.iter().flat_map(|a| a.then.iter());
        for edge in edges.filter(|e| e.forget.is_empty()) {
            let next = if edge.to == REST {
                set.rest().map(|r| r.id.clone())
            } else {
                Some(edge.to.clone())
            };
            todo.extend(next);
        }
    }
    false
}

/// Rolls back one version. The last remaining version is refused, and so is a version that does not exist.
fn delete_version(root: &std::path::Path, id: &str, n: &str) -> Response {
    let version: u32 = match n.parse() {
        Ok(v) => v,
        Err(_) => return super::bad_request(format!("version {n:?} is not a whole number")),
    };
    let versions = match flowlib::versions(root, id) {
        Ok(v) => v,
        Err(e) => return server_error(e),
    };
    if !versions.contains(&version) {
        return Response::json(
            404,
            &serde_json::json!({ "error": format!("no version {version} of flow {id}") }),
        );
    }
    if versions.len() == 1 {
        return Response::json(
            409,
            &serde_json::json!({ "error": format!(
                "version {version} is the only version of {id}; delete the flow's directory by hand if you mean to remove it, after taking it off every bot that names it"
            ) }),
        );
    }
    match flowlib::delete(root, id, version) {
        Ok(()) => {
            let latest = versions.iter().copied().filter(|v| *v != version).max();
            Response::json(
                200,
                &serde_json::json!({
                    "deleted": { "id": id, "version": version },
                    "latest_version": latest,
                }),
            )
        }
        Err(e) => server_error(e),
    }
}

/// What a save would refuse (errors) and what it would only mention (warnings).
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) errors: Vec<String>,
    pub(super) warnings: Vec<String>,
}

/// Every top-level key `FlowDef` deserializes; anything else is silently
/// dropped by serde and would be lost on the next save — which is exactly why
/// it is worth a warning.
const KNOWN_KEYS: &[&str] = &[
    "id",
    "version",
    "roles",
    "required_roles",
    "actions",
    "fast_path",
    "reply_template",
    "templates",
    "follow_up_ms",
    "description",
    "disabled",
    "inputs",
];

pub(super) fn check_flow(body: &serde_json::Value) -> Report {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if let Some(map) = body.as_object() {
        for key in map.keys() {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                warnings.push(format!(
                    "unknown field `{key}` will be dropped on save — the engine does not read it"
                ));
            }
        }
    }

    let flow: FlowDef = match serde_json::from_value(body.clone()) {
        Ok(f) => f,
        Err(e) => {
            errors.push(format!("not a valid flow document: {e}"));
            return Report { errors, warnings };
        }
    };

    for e in flow.validate() {
        errors.push(e.to_string());
    }
    // A flow under a reserved id would make every set it joins refuse to load (FlowSet::new).
    if [GENERAL, CLOSING, REST].contains(&flow.id.as_str()) {
        errors.push(FlowError::ReservedFlowId(flow.id.clone()).to_string());
    }

    // Template ids are never checked by the engine until reply time, where a
    // missing one fails the turn — catch it at save time instead. The field
    // carries a small grammar: "" is silent, "$out:action.field" takes the
    // reply from an action's output, anything else names a template.
    if let Some(t) = &flow.reply_template {
        if let Some(rest) = t.strip_prefix("$out:") {
            match rest.split_once('.') {
                Some((action, field)) if !action.is_empty() && !field.is_empty() => {
                    if !flow.actions.iter().any(|a| a.name.as_str() == action) {
                        errors.push(format!(
                            "reply_template reads `$out:{action}.{field}`, but no action is named `{action}`"
                        ));
                    }
                }
                _ => errors.push(format!(
                    "reply_template `{t}` is a malformed $out ref — the shape is $out:action.field"
                )),
            }
        } else if !t.is_empty() && !flow.templates.contains_key(t) {
            errors.push(format!(
                "reply_template names `{t}`, which is not in templates"
            ));
        }
    }
    for (i, rule) in flow.fast_path.iter().enumerate() {
        let t = &rule.reply_template;
        if t.starts_with("$out:") {
            // The fast path runs no actions, so there is no output to read.
            errors.push(format!(
                "fast_path[{i}] uses `{t}`: the fast path runs zero actions, so an action-output \
                 reply is unreachable there — name a template or use \"\" for silence"
            ));
        } else if !t.is_empty() && !flow.templates.contains_key(t) {
            errors.push(format!(
                "fast_path[{i}] names template `{t}`, which is not in templates"
            ));
        }
    }

    // Where WhatsApp draws a choice down, and edges no option can match (chat-elements plan).
    for w in flow.warnings() {
        warnings.push(w.to_string());
    }

    // Advisory only: what v2 keeps but does not act on yet.
    for action in &flow.actions {
        if let Guard::IntentIs(i) = &action.when {
            warnings.push(format!(
                "action `{}` waits for intent `{i}`: v2 has no intent classifier yet, so it is never offered",
                action.name
            ));
        }
    }
    if !flow.fast_path.is_empty() {
        warnings.push(
            "fast_path is kept but v2 does not run it yet: these rules answer nothing".into(),
        );
    }
    if flow
        .reply_template
        .as_deref()
        .is_some_and(|t| !t.is_empty())
        || !flow.templates.is_empty()
    {
        warnings.push(
            "reply_template and templates are kept but v2 does not render them yet: the model writes every reply"
                .into(),
        );
    }
    if flow.follow_up_ms.is_some() {
        warnings.push("follow_up_ms is kept but v2 does not wake conversations yet".into());
    }
    for action in &flow.actions {
        if !action.reads.is_empty() || !action.writes.is_empty() || !action.args.is_empty() {
            warnings.push(format!(
                "action `{}`: reads, writes and args are checked but v2 does not run them yet; the model fills the tool's arguments",
                action.name
            ));
        }
    }
    for action in &flow.actions {
        warnings.push(format!(
            "action `{}` offers tool `{}`: the bot must have a tool by that name (its own, a module's, or a built-in one), or nothing is offered",
            action.name, action.component
        ));
    }

    Report { errors, warnings }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HELLO: &str = include_str!("../../core/tests/fixtures/flows/hello.json");
    const TRIP: &str = include_str!("../../core/tests/fixtures/flows/trip_test.json");

    #[test]
    fn a_minimal_flow_is_clean() {
        let body = json!({"id":"f","version":1,"roles":{},"required_roles":[],"actions":[],"fast_path":[],"reply_template":null});
        let report = check_flow(&body);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn the_v1_fixtures_have_no_errors() {
        let hello: serde_json::Value = serde_json::from_str(HELLO).unwrap();
        let report = check_flow(&hello);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.warnings.contains(
            &"fast_path is kept but v2 does not run it yet: these rules answer nothing".to_string()
        ));
        assert!(report.warnings.contains(
            &"reply_template and templates are kept but v2 does not render them yet: the model writes every reply".to_string()
        ));

        let trip: serde_json::Value = serde_json::from_str(TRIP).unwrap();
        let report = check_flow(&trip);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }

    #[test]
    fn an_unknown_key_warns() {
        let body = json!({"id":"f","version":1,"roles":{},"required_roles":[],"actions":[],"fast_path":[],"reply_template":null,"colour":1});
        let report = check_flow(&body);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("unknown field `colour`")),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn not_a_flow_is_one_error() {
        let report = check_flow(&json!({"id": 3}));
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].starts_with("not a valid flow document"));
    }

    #[test]
    fn validate_errors_are_reported() {
        let body = json!({"id":"f","version":1,"roles":{},"required_roles":["ghost"],"actions":[],"fast_path":[],"reply_template":null});
        let report = check_flow(&body);
        assert_eq!(
            report.errors,
            vec!["flow does not define role ghost".to_string()]
        );
    }

    #[test]
    fn reply_template_must_name_a_template() {
        let body = json!({"id":"f","version":1,"roles":{},"required_roles":[],"actions":[],"fast_path":[],"reply_template":"nope"});
        let report = check_flow(&body);
        assert!(
            report.errors.iter().any(|e| e.contains("not in templates")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn reply_template_out_ref_needs_its_action() {
        let missing = json!({"id":"f","version":1,"roles":{},"required_roles":[],"actions":[],"fast_path":[],"reply_template":"$out:fetch.text"});
        let report = check_flow(&missing);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("no action is named `fetch`")),
            "{:?}",
            report.errors
        );

        let malformed = json!({"id":"f","version":1,"roles":{},"required_roles":[],"actions":[],"fast_path":[],"reply_template":"$out:bad"});
        let report = check_flow(&malformed);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("malformed $out ref")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn fast_path_cannot_reply_from_an_action() {
        let body = json!({"id":"f","version":1,"roles":{},"required_roles":[],"actions":[],"reply_template":null,
            "fast_path":[{"match_on":null,"pattern":"hi","sets":{},"reply_template":"$out:a.b"}]});
        let report = check_flow(&body);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.starts_with("fast_path[0] uses")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn intent_guard_warns() {
        let body = json!({"id":"f","version":1,"roles":{},"required_roles":[],"fast_path":[],"reply_template":null,
            "actions":[{"name":"buy","component":"shop","reads":[],"writes":[],"write_scope":"conversation","args":{},
                "when":{"when":"intent_is","value":"purchase"}}]});
        let report = check_flow(&body);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.warnings.contains(
            &"action `buy` waits for intent `purchase`: v2 has no intent classifier yet, so it is never offered".to_string()
        ));
        assert!(report.warnings.contains(
            &"action `buy` offers tool `shop`: the bot must have a tool by that name (its own, a module's, or a built-in one), or nothing is offered".to_string()
        ));
        assert!(!report
            .warnings
            .iter()
            .any(|w| w.contains("reads, writes and args are checked")));
    }

    use std::path::Path;
    use std::sync::Arc;

    fn admin(root: &Path) -> Arc<super::super::Admin> {
        Arc::new(super::super::Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: crate::process_is_set(),
            hooks: Arc::new(crate::Standalone),
            chats: Default::default(),
        })
    }

    fn request(method: &str, path: &str, token: Option<&str>, body: &str) -> Request {
        Request {
            method: method.into(),
            target: path.into(),
            headers: token
                .map(|t| vec![("authorization".into(), format!("Bearer {t}"))])
                .unwrap_or_default(),
            body: body.as_bytes().to_vec(),
            keep_alive: false,
        }
    }

    async fn call(
        admin: &Arc<super::super::Admin>,
        method: &str,
        path: &str,
        body: &str,
    ) -> Response {
        super::super::route(admin, &request(method, path, Some("the-token"), body)).await
    }

    fn json_of(response: &Response) -> serde_json::Value {
        serde_json::from_slice(&response.body).expect("a JSON body")
    }

    fn flow(id: &str, version: u32) -> String {
        json!({"id": id, "version": version, "roles": {}, "required_roles": [], "actions": [], "fast_path": [], "reply_template": null}).to_string()
    }

    const GHOST: &str = r#"{"id":"trip","version":1,"roles":{},"required_roles":["ghost"],"actions":[],"fast_path":[],"reply_template":null}"#;

    /// C1b: saves of one flow version at once are serialised by the save lock, so exactly one
    /// writes it and every other is told to bump the version (409), not failed by the store.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_version_saved_at_once_lands_once_and_the_rest_must_bump() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let saves: Vec<_> = (0..4)
            .map(|_| {
                let a = a.clone();
                tokio::spawn(
                    async move { call(&a, "POST", "/api/flows/trip", &flow("trip", 1)).await },
                )
            })
            .collect();
        let mut statuses = Vec::new();
        for save in saves {
            statuses.push(save.await.expect("the save ran").status);
        }
        statuses.sort_unstable();
        assert_eq!(statuses, vec![200, 409, 409, 409]);
    }

    #[tokio::test]
    async fn listing_is_empty_then_shows_a_saved_flow() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = call(&a, "GET", "/api/flows", "").await;
        assert_eq!(r.status, 200);
        assert_eq!(json_of(&r), json!({"flows": []}));

        let r = call(&a, "POST", "/api/flows/trip", &flow("trip", 1)).await;
        assert_eq!(r.status, 200);
        assert_eq!(json_of(&r)["saved"]["version"], 1);

        let r = call(&a, "GET", "/api/flows", "").await;
        assert_eq!(
            json_of(&r),
            json!({"flows": [{"id": "trip", "latest_version": 1}]})
        );
    }

    #[tokio::test]
    async fn a_save_must_bump_the_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        assert_eq!(
            call(&a, "POST", "/api/flows/trip", &flow("trip", 1))
                .await
                .status,
            200
        );

        let r = call(&a, "POST", "/api/flows/trip", &flow("trip", 1)).await;
        assert_eq!(r.status, 409);
        assert_eq!(json_of(&r)["latest_version"], 1);

        assert_eq!(
            call(&a, "POST", "/api/flows/trip", &flow("trip", 2))
                .await
                .status,
            200
        );

        let r = call(&a, "GET", "/api/flows/trip", "").await;
        assert_eq!(json_of(&r)["version"], 2);
        let r = call(&a, "GET", "/api/flows/trip?version=1", "").await;
        assert_eq!(json_of(&r)["version"], 1);
        let r = call(&a, "GET", "/api/flows/trip/versions", "").await;
        assert_eq!(json_of(&r), json!({"versions": [1, 2]}));
    }

    #[tokio::test]
    async fn an_invalid_flow_is_422_and_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = call(&a, "POST", "/api/flows/trip", GHOST).await;
        assert_eq!(r.status, 422);
        let errors = json_of(&r)["errors"].to_string();
        assert!(errors.contains("ghost"), "{errors}");
        assert!(!dir.path().join("flows").join("trip").exists());
    }

    /// A flow with a form for two details and a choice of three (chat-elements plan, CE-4).
    fn with_inputs(version: u32) -> serde_json::Value {
        json!({
            "id": "returns", "version": version,
            "roles": { "order": "order.number", "reason": "return.reason" },
            "required_roles": ["order", "reason"],
            "actions": [], "fast_path": [], "reply_template": null,
            "inputs": {
                "order": { "label": "Order number", "input": { "type": "text" } },
                "reason": { "label": "Reason", "input": { "type": "choice", "options": [
                    { "id": "damaged", "label": "Damaged" },
                    { "id": "wrong_item", "label": "Wrong item" },
                    { "id": "late", "label": "It arrived much later than promised" },
                ] } },
            },
        })
    }

    /// CE-4. A flow saved with `inputs` reads back with them, with no "will be dropped" warning,
    /// and the validator's warning about a long label is shown at save.
    #[tokio::test]
    async fn a_flow_with_inputs_round_trips_through_a_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let sent = with_inputs(1);
        let r = call(&a, "POST", "/api/flows/returns", &sent.to_string()).await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let warnings = json_of(&r)["warnings"].to_string();
        assert!(!warnings.contains("will be dropped"), "{warnings}");
        assert!(
            warnings.contains("on WhatsApp the choice for reason is sent as numbered text"),
            "{warnings}"
        );
        let r = call(&a, "GET", "/api/flows/returns", "").await;
        assert_eq!(json_of(&r)["inputs"], sent["inputs"]);
    }

    /// CE-4. An `inputs` entry the validator refuses is a 422 with its message, and nothing is
    /// written.
    #[tokio::test]
    async fn an_invalid_inputs_entry_is_refused_with_the_validators_message() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let mut ghost = with_inputs(1);
        ghost["inputs"]["ghost"] = json!({ "label": "Ghost", "input": { "type": "text" } });
        let mut empty = with_inputs(1);
        empty["inputs"]["reason"]["input"]["options"] = json!([]);
        for (flow, message) in [
            (ghost, "inputs names ghost, which is not a role of the flow"),
            (empty, "the choice for reason has no options"),
        ] {
            let r = call(&a, "POST", "/api/flows/returns", &flow.to_string()).await;
            assert_eq!(r.status, 422);
            let errors = json_of(&r)["errors"].to_string();
            assert!(errors.contains(message), "{errors}");
        }
        assert!(!dir.path().join("flows").join("returns").exists());
    }

    #[tokio::test]
    async fn a_mismatched_id_is_422() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = call(&a, "POST", "/api/flows/trip", &flow("other", 1)).await;
        assert_eq!(r.status, 422);
    }

    #[tokio::test]
    async fn delete_rolls_back_but_never_the_last() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        assert_eq!(
            call(&a, "POST", "/api/flows/trip", &flow("trip", 1))
                .await
                .status,
            200
        );
        assert_eq!(
            call(&a, "POST", "/api/flows/trip", &flow("trip", 2))
                .await
                .status,
            200
        );

        let r = call(&a, "DELETE", "/api/flows/trip/versions/2", "").await;
        assert_eq!(r.status, 200);
        assert_eq!(json_of(&r)["latest_version"], 1);

        let r = call(&a, "DELETE", "/api/flows/trip/versions/1", "").await;
        assert_eq!(r.status, 409);

        let r = call(&a, "DELETE", "/api/flows/trip/versions/7", "").await;
        assert_eq!(r.status, 404);
    }

    #[tokio::test]
    async fn unknown_flow_is_404() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = call(&a, "GET", "/api/flows/nope", "").await;
        assert_eq!(r.status, 404);
    }

    #[tokio::test]
    async fn a_bad_id_is_400() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = call(&a, "GET", "/api/flows/..%2Fx", "").await;
        assert_eq!(r.status, 400);
        let r = call(&a, "POST", "/api/flows/a.b", &flow("a.b", 1)).await;
        assert_eq!(r.status, 400);
    }

    #[tokio::test]
    async fn validate_reports_without_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = call(&a, "POST", "/api/validate-flow", GHOST).await;
        assert_eq!(r.status, 200);
        assert_eq!(json_of(&r)["ok"], false);
        assert!(!dir.path().join("flows").exists());
    }

    // ---- flow handoffs (FH-3) ----

    #[test]
    fn a_flow_under_a_reserved_id_is_refused() {
        for id in [GENERAL, REST] {
            let report = check_flow(&serde_json::from_str(&flow(id, 1)).expect("json"));
            assert!(
                report.errors.iter().any(|e| e.contains("reserved")),
                "{id}: {:?}",
                report.errors
            );
        }
    }

    /// `closing` is the classifier's option for a customer who is done (flow-closing plan).
    #[test]
    fn a_flow_named_closing_is_refused() {
        let report = check_flow(&serde_json::from_str(&flow(CLOSING, 1)).expect("json"));
        assert!(
            report.errors.iter().any(|e| e.contains("reserved")),
            "{:?}",
            report.errors
        );
    }

    /// A flow with one action on `tool` and its edges, named `id`.
    fn with_edges(id: &str, version: u32, then: serde_json::Value) -> String {
        json!({"id": id, "version": version, "roles": {"email": "customer.email"}, "required_roles": [],
            "actions": [{"name": "step", "component": "find_customer", "reads": [], "writes": [],
                "write_scope": "conversation", "args": {}, "when": {"when": "always"}, "then": then}],
            "fast_path": [], "reply_template": null})
        .to_string()
    }

    /// A bot `acme` the admin can save flows for: a `[[bots]]` entry of config.toml.
    fn acme_bot(root: &Path) {
        std::fs::write(root.join("config.toml"), "[[bots]]\nid = \"acme\"\n").expect("config.toml");
    }

    #[tokio::test]
    async fn an_edge_survives_a_save_and_a_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        let then = json!([{"on": "refused", "when": {"when": "role_is", "value": {"role": "email", "any_of": ["x@example.com"]}},
            "to": "rest"}, {"to": "other", "forget": ["email"]}]);
        let r = call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, then.clone()),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let r = call(&a, "GET", "/api/flows/one?bot=acme", "").await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(json_of(&r)["actions"][0]["then"], then);
    }

    /// Edges that go round with nothing forgotten draw a warning at the save; one that forgets on the
    /// way back does not; an edge to a flow the bot lacks is named.
    #[tokio::test]
    async fn a_loop_that_forgets_nothing_warns_at_the_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        let warnings = |r: &Response| -> Vec<String> {
            json_of(r)["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .map(|w| w.as_str().expect("text").to_string())
                .collect()
        };
        let r = call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, json!([{"to": "two"}])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(
            warnings(&r).iter().any(|w| w.contains("two")),
            "an edge to a flow not there yet: {:?}",
            warnings(&r)
        );
        let r = call(
            &a,
            "POST",
            "/api/flows/two?bot=acme",
            &with_edges("two", 1, json!([{"to": "one"}])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let loops = |w: &Vec<String>| w.iter().filter(|w| w.contains("leads back")).count();
        assert_eq!(loops(&warnings(&r)), 2, "{:?}", warnings(&r));
        let r = call(
            &a,
            "POST",
            "/api/flows/two?bot=acme",
            &with_edges("two", 2, json!([{"to": "one", "forget": ["email"]}])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(loops(&warnings(&r)), 0, "{:?}", warnings(&r));
    }

    /// S5d: saving a bot's own flow that has a shared flow of that name says the bot's one now
    /// stands in for it (a bot reads its own folder first, S5c); one with no shared namesake does not.
    #[tokio::test]
    async fn a_bot_flow_that_stands_in_for_a_shared_one_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        let shared = call(
            &a,
            "POST",
            "/api/flows/one",
            &with_edges("one", 1, json!([])),
        )
        .await;
        assert_eq!(
            shared.status,
            200,
            "{}",
            String::from_utf8_lossy(&shared.body)
        );
        let said = |r: &Response| json_of(r)["warnings"].to_string();
        let own = call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, json!([])),
        )
        .await;
        assert_eq!(own.status, 200, "{}", String::from_utf8_lossy(&own.body));
        assert!(
            said(&own).contains("stands in for the shared flow one"),
            "{}",
            said(&own)
        );
        let alone = call(
            &a,
            "POST",
            "/api/flows/two?bot=acme",
            &with_edges("two", 1, json!([])),
        )
        .await;
        assert!(!said(&alone).contains("stands in"), "{}", said(&alone));
    }

    fn config(root: &Path) -> String {
        std::fs::read_to_string(root.join("config.toml")).expect("config.toml")
    }

    /// S5o (owner's answer c): the first flow saved into a bot's empty folder, while it has no
    /// default, becomes its default in the same request, and the reply says so.
    #[tokio::test]
    async fn the_first_flow_saved_for_a_bot_becomes_its_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        let r = call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, json!([])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(json_of(&r)["default"]
            .as_str()
            .is_some_and(|s| s.contains("default")));
        let cfg = crate::config::AppConfig::parse(&config(dir.path())).expect("loads");
        assert_eq!(cfg.bots[0].flow.as_deref(), Some("one"));
        crate::bots::load_bots(&config(dir.path()), dir.path()).expect("and it runs");
    }

    /// S5o: a second flow, or a bot that already has a default, moves nothing.
    #[tokio::test]
    async fn a_second_flow_does_not_move_the_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, json!([])),
        )
        .await;
        let r = call(
            &a,
            "POST",
            "/api/flows/two?bot=acme",
            &with_edges("two", 1, json!([])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(json_of(&r)["default"].is_null(), "{}", json_of(&r));
        let cfg = crate::config::AppConfig::parse(&config(dir.path())).expect("loads");
        assert_eq!(cfg.bots[0].flow.as_deref(), Some("one"));
    }

    /// S5o, S5 review 2: a first flow that cannot be made the default (config.toml would no
    /// longer start with it named) is still saved, and the reply says why it is not the default.
    #[tokio::test]
    async fn a_first_flow_that_cannot_be_made_default_is_saved_and_says_why() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"nosuch\"\n[[bots]]\nid = \"acme\"\n",
        )
        .expect("config.toml");
        let before = config(dir.path());
        let a = admin(dir.path());
        let r = call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, json!([])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let said = json_of(&r)["default"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(
            said.contains("saved, but not made acme's default"),
            "{said}"
        );
        assert_eq!(config(dir.path()), before, "config.toml is not touched");
    }

    /// S5o: the list names the default, the bot's own or the one it inherits from config.toml.
    #[tokio::test]
    async fn the_flow_list_names_the_default_own_or_inherited() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[library]\nflow = \"shared\"\n[[bots]]\nid = \"acme\"\n[[bots]]\nid = \"beta\"\nflow = \"mine\"\n",
        )
        .expect("config.toml");
        let a = admin(dir.path());
        let acme = call(&a, "GET", "/api/flows?bot=acme", "").await;
        assert_eq!(json_of(&acme)["default"], "shared", "inherited");
        let beta = call(&a, "GET", "/api/flows?bot=beta&off=1", "").await;
        assert_eq!(json_of(&beta)["default"], "mine", "its own");
        let library = call(&a, "GET", "/api/flows", "").await;
        assert_eq!(json_of(&library)["default"], "shared");
    }

    /// S5o: "make default" is a save of the bot's flow key.
    #[tokio::test]
    async fn making_a_flow_the_default_writes_the_bot_s_flow_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        call(
            &a,
            "POST",
            "/api/flows/one?bot=acme",
            &with_edges("one", 1, json!([])),
        )
        .await;
        call(
            &a,
            "POST",
            "/api/flows/two?bot=acme",
            &with_edges("two", 1, json!([])),
        )
        .await;
        let r = call(
            &a,
            "POST",
            "/api/settings",
            r#"{"bot":"acme","values":{"flow":"two"}}"#,
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let cfg = crate::config::AppConfig::parse(&config(dir.path())).expect("loads");
        assert_eq!(cfg.bots[0].flow.as_deref(), Some("two"));
        let listed = call(&a, "GET", "/api/flows?bot=acme", "").await;
        assert_eq!(json_of(&listed)["default"], "two");
    }

    /// S5o: a default naming a flow in neither the bot's folder nor the library is refused at
    /// the save, as startup would refuse it.
    #[tokio::test]
    async fn a_default_naming_no_flow_is_refused_at_the_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        acme_bot(dir.path());
        let a = admin(dir.path());
        let before = config(dir.path());
        let r = call(
            &a,
            "POST",
            "/api/settings",
            r#"{"bot":"acme","values":{"flow":"nowhere"}}"#,
        )
        .await;
        assert_eq!(r.status, 400);
        assert_eq!(config(dir.path()), before);
    }

    /// Page plan P6 (3h): both lists name each shared flow bots run as their default, with those
    /// bots; a bot with its own flow of that name runs its own, and is not named.
    #[tokio::test]
    async fn the_flow_lists_name_the_bots_that_run_a_shared_flow() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[library]\nflow = \"order\"\n[[bots]]\nid = \"sales\"\n[[bots]]\nid = \"returns\"\n\
             flow = \"order\"\n[[bots]]\nid = \"own\"\n",
        )
        .expect("config.toml");
        let a = admin(dir.path());
        for path in ["/api/flows/order", "/api/flows/order?bot=own"] {
            let r = call(&a, "POST", path, &with_edges("order", 1, json!([]))).await;
            assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        }
        let named = json!({"order": ["sales", "returns"]});
        let library = call(&a, "GET", "/api/flows", "").await;
        assert_eq!(json_of(&library)["used_by"], named, "Shared's list");
        let sales = call(&a, "GET", "/api/flows?bot=sales&off=1", "").await;
        assert_eq!(json_of(&sales)["used_by"], named, "a bot's list");
    }

    /// Page plan P6 (3h): "Copy into this bot" is a read of the shared flow and a save of it into
    /// the bot's folder; the copy then stands in, so the bot no longer runs the shared one, and its
    /// default, inherited, stays as it was.
    #[tokio::test]
    async fn a_copy_into_a_bot_stands_in_for_the_shared_flow() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[library]\nflow = \"order\"\n[[bots]]\nid = \"sales\"\n",
        )
        .expect("config.toml");
        let a = admin(dir.path());
        let r = call(
            &a,
            "POST",
            "/api/flows/order",
            &with_edges("order", 1, json!([])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        let before = config(dir.path());
        let shared = call(&a, "GET", "/api/flows/order", "").await;
        assert_eq!(shared.status, 200);
        let copied = call(
            &a,
            "POST",
            "/api/flows/order?bot=sales",
            &String::from_utf8_lossy(&shared.body),
        )
        .await;
        assert_eq!(
            copied.status,
            200,
            "{}",
            String::from_utf8_lossy(&copied.body)
        );
        assert!(
            json_of(&copied)["warnings"]
                .to_string()
                .contains("stands in for the shared flow order"),
            "{}",
            json_of(&copied)
        );
        let listed = json_of(&call(&a, "GET", "/api/flows?bot=sales", "").await);
        assert_eq!(listed["flows"][0]["id"], "order", "{listed}");
        assert!(listed["used_by"].is_null(), "{listed}");
        assert_eq!(config(dir.path()), before, "the default is not moved");
    }

    #[tokio::test]
    async fn flow_routes_need_the_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = admin(dir.path());
        let r = super::super::route(&a, &request("GET", "/api/flows", None, "")).await;
        assert_eq!(r.status, 401);
    }
}
