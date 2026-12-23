//! Commands without a target: the picker, and what keeps it current.

use super::*;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc;

/// The given target, else a picker in a terminal, else an error naming the
/// candidates: live terminals, or with `finished` (for rm) finished ones.
pub(super) fn target(paths: &Paths, given: Option<String>, json: bool, finished: bool) -> Result<String, RpcError> {
    if let Some(t) = given {
        return Ok(t);
    }
    let list = call(paths, "terminal.list", json!({"all": finished}))?;
    let state = if finished { "finished" } else { "live" };
    let live: Vec<&Value> =
        list["terminals"].as_array().into_iter().flatten().filter(|t| t["state"] == state).collect();
    if interactive(json) {
        let live: Vec<Value> = live.into_iter().cloned().collect();
        return choose("which terminal?", &live, &[], finished);
    }
    let names: Vec<String> = live
        .iter()
        .map(|t| match t["name"].as_str() {
            Some(name) => format!("{} ({name})", t["address"].as_str().unwrap_or("?")),
            None => t["address"].as_str().unwrap_or("?").to_string(),
        })
        .collect();
    let message = if names.is_empty() {
        format!("no terminal given, and none are {state}")
    } else {
        format!("which terminal? {}", names.join(", "))
    };
    Err(RpcError::new("needs_target", message, "pass an address like t7 or a name"))
}

pub(super) fn cancelled() -> RpcError {
    RpcError::new("cancelled", "", "")
}

/// Bare `hc`: a picker with "new" on top in a terminal, an overview when piped.
pub(super) fn bare(paths: &Paths, json: bool) -> Result<Option<Out>, RpcError> {
    let list = call(paths, "terminal.list", json!({}))?;
    if !interactive(json) {
        let mut r = list;
        r["commands"] = json!(["hc run <cmd>", "hc ls", "hc read <t>", "hc attach <t>", "hc --skill"]);
        let human = table(&r);
        return Ok(Some(Out { json: r, human }));
    }
    let mut choices = vec![picker::Item {
        value: String::new(),
        mark: "\x1b[36m+\x1b[39m".into(),
        head: "new".into(),
        rest: "\x1b[2ma shell here\x1b[22m".into(),
        short: "a shell here".into(),
        search: vec!["new".into(), "a shell here".into()],
        fresh: true,
        ..Default::default()
    }];
    // A shell on each connected machine too (`+name`: no address starts with +),
    // but not on a temporary one: a sandbox is an agent's, not a place to go.
    let connected = list["machines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["state"] == "connected" && m["temporary"] != true);
    choices.extend(connected.filter_map(|m| m["name"].as_str()).map(|name| picker::Item {
        value: format!("+{name}"),
        mark: "\x1b[36m+\x1b[39m".into(),
        head: format!("new on {name}"),
        rest: "\x1b[2ma shell there, in its home\x1b[22m".into(),
        short: format!("a shell on {name}"),
        search: vec![format!("new on {name}"), "a shell there, in its home".into()],
        fresh: true,
        ..Default::default()
    }));
    let terminals = list["terminals"].as_array().map(Vec::as_slice).unwrap_or_default();
    let chosen = choose("herdr-core", terminals, &choices, false)?;
    let address = if chosen.is_empty() {
        // Our shell if we have one, else the machine's own (Windows has no $SHELL).
        let argv: Vec<String> = std::env::var("SHELL").into_iter().filter(|s| !s.is_empty()).collect();
        let r = call(paths, "terminal.run", json!({"argv": argv, "cwd": here()}))?;
        r["address"].as_str().unwrap_or_default().to_string()
    } else if let Some(machine) = chosen.strip_prefix('+') {
        // No program: its own shell, whatever that is there.
        let r = call(paths, "terminal.run", json!({"on": machine}))?;
        r["address"].as_str().unwrap_or_default().to_string()
    } else {
        chosen
    };
    eprintln!("{}", crate::attach::run(paths, &address, false, 0)?);
    Ok(None)
}

/// The picker over `terminals`, `first` on top, kept current while it is open.
fn choose(title: &str, terminals: &[Value], first: &[picker::Item], finished: bool) -> Result<String, RpcError> {
    let rows = |terminals: &[Value]| -> Vec<picker::Order> {
        let rows = |ts: Vec<Value>| first.iter().cloned().chain(items(&ts, false)).collect();
        orders(terminals).into_iter().map(|(name, ts)| (name, rows(ts))).collect()
    };
    let (lines, mut now) = (watch(), terminals.to_vec());
    let news = || {
        let changed = lines.try_iter().map(|line| follow(&mut now, &line, finished)).count() > 0;
        let shown = |t: &&Value| !finished || t["state"] == "finished";
        changed.then(|| rows(&now.iter().filter(shown).cloned().collect::<Vec<_>>()))
    };
    picker::pick(title, rows(terminals), news).ok_or_else(cancelled)
}

/// Every line of `events.subscribe`, its reply first, until nobody listens. A
/// core that restarts is asked again.
fn watch() -> mpsc::Receiver<Value> {
    let (tell, lines) = mpsc::channel();
    std::thread::spawn(move || {
        let ask = json!({"jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": {}}).to_string() + "\n";
        loop {
            let core = Paths::from_env().ok().and_then(|paths| client::connect_existing(&paths));
            if let Some(core) = core.filter(|core| (&*core).write_all(ask.as_bytes()).is_ok()) {
                for line in BufReader::new(&core).lines().map_while(Result::ok) {
                    // At the latest a heartbeat finds the picker closed.
                    if tell.send(serde_json::from_str(&line).unwrap_or_default()).is_err() {
                        return;
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
    lines
}

/// Applies a line of `events.subscribe` (its reply too) to the terminals so
/// far. One that ends stays, saying how: its row must not turn into another's.
fn follow(terminals: &mut Vec<Value>, line: &Value, finished: bool) {
    let wanted = |t: &Value| finished || t["state"] == "live";
    if let Some(all) = line["result"]["terminals"].as_array().or(line["params"]["terminals"].as_array()) {
        *terminals = all.iter().filter(|t| wanted(t)).cloned().collect();
        return;
    }
    let event = &line["params"];
    let (kind, data) = (event["type"].as_str().unwrap_or_default(), &event["data"]);
    let known = terminals.iter().position(|t| t["address"] == event["terminal"]);
    match (kind, known) {
        ("created" | "restarted", Some(at)) => terminals[at] = data.clone(),
        ("created" | "restarted", None) if wanted(data) => terminals.push(data.clone()),
        ("removed", Some(at)) => drop(terminals.remove(at)),
        (_, Some(at)) => crate::remote::apply(&mut terminals[at], kind, data),
        _ => {}
    }
}
