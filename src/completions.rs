//! `uwc completions bash|zsh|fish`: what a shell can fill in after `uwc`, made from the same tables as the help and the
//! config, so it cannot fall behind them. And `did_you_mean`, for a name that is in none of them.

use crate::{
    config::ACTIONS,
    layout::Layout,
    options::{DECO, GLOBAL},
    protocol::COMMANDS,
};

/// Of `uwc` itself.
const MAIN: &[(&str, &str)] = &[
    ("msg", "talk to a running uwc"),
    ("doctor", "check what a real session needs"),
    ("completions", "print the completions of a shell"),
    ("--config", "config file"),
    ("--check-config", "validate the config and exit"),
    ("--backend", "udev or winit"),
    ("--headless", "no display: virtual outputs"),
    ("--help", "how to use it"),
    ("--version", "which one it is"),
];

/// The commands of `uwc msg`, with what they do. (One line of the help may be about several.)
pub fn commands() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<(&str, &str)> = Vec::new();
    for (usage, what) in COMMANDS {
        for one in usage.split(" | ") {
            let name = one.split_whitespace().next().unwrap_or_default();
            if name.starts_with(|c: char| c.is_ascii_lowercase()) && !all.iter().any(|(n, _)| *n == name) {
                all.push((name, what));
            }
        }
    }
    all
}

/// What can come after some of them.
fn arguments() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut options: Vec<&str> = DECO.iter().map(|o| o.name).chain(GLOBAL.iter().map(|o| o.name)).collect();
    options.sort_unstable();
    let mut tile: Vec<&str> = Layout::ALL.iter().map(|l| l.name()).collect();
    tile.extend(["off", "cycle", "once", "ratio", "masters"]);
    vec![
        ("get", options.clone()),
        ("set", options),
        ("action", ACTIONS.to_vec()),
        ("tile", tile),
        ("layout", vec!["next"]),
        ("bookmark", vec!["save", "goto", "set"]),
        ("session", vec!["save", "forget"]),
        ("dpms", vec!["on", "off"]),
        ("rule", vec!["clear"]),
    ]
}

/// The script for `shell`, to put where it looks for them (see the Makefile).
pub fn script(shell: &str) -> Option<String> {
    let names = |list: &[(&str, &str)]| list.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(" ");
    let commands = commands();
    match shell {
        "bash" => {
            let cases: String = arguments()
                .iter()
                .map(|(c, words)| format!("            {c}) words=\"{}\" ;;\n", words.join(" ")))
                .collect();
            Some(format!(
                r#"# bash completion for uwc, made by `uwc completions bash`
_uwc() {{
    local words="" at=2
    if [ "$COMP_CWORD" -eq 1 ]; then
        words="{}"
    elif [ "${{COMP_WORDS[1]}}" = completions ]; then
        words="bash zsh fish"
    elif [ "${{COMP_WORDS[1]}}" = msg ]; then
        [ "${{COMP_WORDS[2]}}" = -p ] && at=3
        if [ "$COMP_CWORD" -eq "$at" ]; then
            words="{}"
        elif [ "$COMP_CWORD" -eq $((at + 1)) ]; then
            case "${{COMP_WORDS[at]}}" in
{cases}            esac
        fi
    fi
    COMPREPLY=($(compgen -W "$words" -- "${{COMP_WORDS[COMP_CWORD]}}"))
}}
complete -o default -F _uwc uwc
"#,
                names(MAIN),
                names(&commands),
            ))
        }
        "zsh" => {
            // NAME:WHAT, in single quotes.
            let list = |l: &[(&str, &str)]| -> String {
                l.iter().map(|(n, what)| format!("    '{n}:{}'\n", what.replace('\'', "'\\''"))).collect()
            };
            let cases: String =
                arguments().iter().map(|(c, words)| format!("        {c}) compadd {} ;;\n", words.join(" "))).collect();
            Some(format!(
                r"#compdef uwc
# zsh completion for uwc, made by `uwc completions zsh`
local -a main commands
main=(
{})
commands=(
{})
local at=3
[[ $words[2] == msg && $words[3] == -p ]] && at=4
if (( CURRENT == 2 )); then
    _describe 'command' main
elif [[ $words[2] == completions ]]; then
    compadd bash zsh fish
elif [[ $words[2] != msg ]]; then
    _files
elif (( CURRENT == at )); then
    _describe 'message' commands
elif (( CURRENT == at + 1 )); then
    case $words[at] in
{cases}    esac
fi
",
                list(MAIN),
                list(&commands),
            ))
        }
        "fish" => {
            let quoted = |s: &str| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
            let mut out = String::from("# fish completion for uwc, made by `uwc completions fish`\n");
            for (n, what) in MAIN {
                let what = quoted(what);
                out += &match n.strip_prefix("--") {
                    Some(long) => format!("complete -c uwc -n __fish_use_subcommand -l {long} -d {what}\n"),
                    None => format!("complete -c uwc -f -n __fish_use_subcommand -a {n} -d {what}\n"),
                };
            }
            out += "complete -c uwc -f -n '__fish_seen_subcommand_from completions' -a 'bash zsh fish'\n";
            // The first word after `msg`, and the one after that.
            out += "function __uwc_msg\n    set -l w (commandline -opc)\n    set -e w[1]\n    test \"$w[1]\" = msg; or return 1\n    \
                    set -e w[1]\n    test \"$w[1]\" = -p; and set -e w[1]\n    test \"$w\" = \"$argv\"\nend\n";
            for (n, what) in &commands {
                out += &format!("complete -c uwc -f -n __uwc_msg -a {n} -d {}\n", quoted(what));
            }
            for (c, words) in arguments() {
                out += &format!("complete -c uwc -f -n '__uwc_msg {c}' -a '{}'\n", words.join(" "));
            }
            Some(out)
        }
        _ => None,
    }
}

/// How many letters to add, drop, change or swap with the next to get from `a` to `b`.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut d =
                (rows[i - 1][j] + 1).min(row[j - 1] + 1).min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            row.push(d);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// "; did you mean `...`?" when `word` is nearly one of `names`, else nothing.
pub fn did_you_mean<'a>(word: &str, names: impl IntoIterator<Item = &'a str>) -> String {
    // (A name that long is none, and would take a while.)
    if word.len() > 60 {
        return String::new();
    }
    let near = names.into_iter().map(|n| (distance(word, n), n)).min();
    match near {
        Some((d, n)) if d <= 1 + word.len() / 5 => format!("; did you mean `{n}`?"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typos_are_recognised() {
        let names = ["focus-direction", "zoom", "zoom-reset", "border-width"];
        assert_eq!(did_you_mean("focus-dirction", names), "; did you mean `focus-direction`?");
        assert_eq!(did_you_mean("zomo", names), "; did you mean `zoom`?");
        assert_eq!(did_you_mean("boarder-widht", names), "; did you mean `border-width`?");
        assert_eq!(did_you_mean("frobnicate", names), "");
        assert_eq!(did_you_mean(&"x".repeat(1_000_000), names), "");
    }

    #[test]
    fn every_shell_gets_every_command() {
        for shell in ["bash", "zsh", "fish"] {
            let s = script(shell).unwrap();
            for word in ["state", "unfloat", "pinch-end", "border-width", "toggle-maximize", "monocle", "doctor"] {
                assert!(s.contains(word), "{shell}: {word}");
            }
        }
        assert_eq!(script("csh"), None);
    }
}
