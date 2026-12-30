# Contributing

uwc is one person's project that others may find useful. Bug reports and small changes are welcome.

## Something does not work

Run `uwc doctor` first: it finds the usual reasons. Then open an issue with the form; it asks for what is needed to look into it:
`uwc --version`, what `uwc doctor` says, your GPU and driver, how uwc was started, and `~/.local/state/uwc.log` (the run before is
in `uwc.log.old`). The log names your windows: read it before you post it. For a way around what
[docs/SECURITY.md](docs/SECURITY.md) promises, use "Report a vulnerability" under Security, or an issue that says only that
you found one.

## A change

- For anything larger than a fix, open an issue first. uwc is a canvas with windows on it: a bar, client-side decorations and
  things that a program can do over IPC do not belong in it.
- [docs/HACKING.md](docs/HACKING.md) says how to build and test, and where everything is. [CLAUDE.md](CLAUDE.md) has the
  conventions.
- `make check-all` does what CI does. A bug fix comes with a check that fails without it, a new option with its line in
  `config.def.kdl`.
- Say in the commit message what you tested and what you could not.
- By sending a change you agree that it is under the [MIT license](LICENSE).
