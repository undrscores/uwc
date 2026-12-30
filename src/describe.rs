//! `uwc msg describe`: every option with its value, what it can be, and what `config.def.kdl` says about it. For
//! programs that offer to change them: a new option is in theirs without a word.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::{
    config::{Config, DEFAULT_CONFIG},
    options::{self, Opt, DECO, GLOBAL},
    protocol::Described,
};

/// What the comments in the default config say: next to an option, and above it. (What is above one is also about those
/// that follow, if they have no word of their own.)
fn comments() -> HashMap<&'static str, (String, String)> {
    let names: Vec<&str> = DECO.iter().map(|o| o.name).chain(GLOBAL.iter().map(|o| o.name)).collect();
    let (mut all, mut above, mut fresh) = (HashMap::new(), Vec::<&str>::new(), false);
    let inside = DEFAULT_CONFIG.lines().skip_while(|l| !l.starts_with("options {")).take_while(|l| *l != "}");
    for line in inside.skip(1) {
        let line = line.trim();
        let (comment, text) = line.strip_prefix("//").map_or((false, line), |l| (true, l.trim()));
        let first = text.split_whitespace().next().unwrap_or("");
        let name = names.iter().find(|n| **n == first);
        // (A sentence can begin with the name of one: a line that sets it has a value next, and no other words.)
        let sets = |n: &&&str| {
            let value = text[n.len()..].split("//").next().unwrap_or("").trim();
            !comment || value.starts_with(['"', '-']) || value.parse::<f64>().is_ok()
        };
        if let Some(name) = name.filter(sets) {
            let beside = text.split_once(" // ").map_or("", |t| t.1).trim().to_string();
            let more = if fresh && !beside.is_empty() { String::new() } else { above.join(" ") };
            all.entry(*name).or_insert((beside, more));
            fresh = true;
        } else if line.is_empty() {
            above.clear();
        } else if comment {
            if std::mem::take(&mut fresh) {
                above.clear();
            }
            above.push(text);
        }
    }
    all
}

fn table<T>(table: &[Opt<T>], now: &T, first: &T, about: &mut HashMap<&str, (String, String)>) -> Vec<Described> {
    let one = |o: &Opt<T>| {
        let (short, more) = about.remove(o.name).unwrap_or_default();
        Described {
            name: o.name,
            kind: o.kind,
            words: o.words,
            range: o.range,
            value: (o.get)(now),
            default: (o.get)(first),
            about: short,
            more,
        }
    };
    table.iter().map(one).collect()
}

/// `first`: how everything is when nobody says otherwise.
pub fn all(now: &Config, first: &Config) -> Vec<Described> {
    let mut about = comments();
    let mut all = table(GLOBAL, now, first, &mut about);
    all.extend(table(DECO, &now.deco, &first.deco, &mut about));
    all
}

/// Every option and its value, for `get`.
pub fn values(now: &Config) -> Map<String, Value> {
    let mut all = options::json(GLOBAL, now);
    all.extend(options::json(DECO, &now.deco));
    all
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_option_is_described() {
        let all = all(&Config::default(), &Config::default());
        let get = |name: &str| all.iter().find(|o| o.name == name).unwrap();
        for o in &all {
            assert!(!o.about.is_empty() || !o.more.is_empty(), "nothing in config.def.kdl is about `{}`", o.name);
            assert!(o.kind != "words" || o.words.len() > 1, "{}", o.name);
        }
        let corner = get("corner-radius");
        assert_eq!((corner.kind, &corner.default), ("number", &json!(0.0)));
        assert!(corner.about.starts_with("rounded window corners") && corner.more.contains("scale with zoom"));
        assert_eq!(get("mod-key").about, "what `Mod` means in binds: Super (default), Alt, Ctrl, Shift");
        assert_eq!(get("background-grid").words, ["none", "dots", "crosses", "lines"]);
        assert!(get("background-grid-size").more.contains("canvas px apart"), "from above the first of them");
    }
}
