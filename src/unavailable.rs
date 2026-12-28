use clap::builder::TypedValueParser;
use clap::{Arg, ArgMatches, Command};
use dekopon_provider_sdk::provider::Usage;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Absent,
    Command,
    Flag,
    Unlisted,
    UnscopedSearch,
    Syntax,
}

#[derive(Clone, Copy)]
pub(crate) enum Arity {
    Boolean,
    Value,
}

#[derive(Clone, Copy)]
pub(crate) struct Flag {
    pub name: &'static str,
    pub short: Option<char>,
    pub arity: Arity,
}

pub(crate) enum Parsing {
    Flags,
    PassThrough,
    NoPositionals,
}

pub(crate) struct Entry {
    pub command: &'static str,
    pub kind: Kind,
    pub reason: &'static str,
    pub flags: Vec<Flag>,
    pub parsing: Parsing,
    pub aliases: &'static str,
    pub inherited: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
enum EntryError {
    Missing(&'static str),
    Invalid(&'static str),
    ExtraColumn,
}

impl std::fmt::Display for EntryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(field) => write!(f, "missing {field}"),
            Self::Invalid(field) => write!(f, "invalid {field}"),
            Self::ExtraColumn => f.write_str("extra registry column"),
        }
    }
}

fn parse_flag(token: &'static str) -> Result<Flag, EntryError> {
    let (spelling, arity) = token
        .split_once(':')
        .ok_or(EntryError::Missing("flag arity"))?;
    let arity = match arity {
        "bool" => Arity::Boolean,
        "value" => Arity::Value,
        _ => return Err(EntryError::Invalid("flag arity")),
    };
    let (name, short) = match spelling.split_once('/') {
        Some((name, short)) => {
            let mut chars = short.chars();
            let short = chars.next().ok_or(EntryError::Missing("short flag"))?;
            if chars.next().is_some() {
                return Err(EntryError::Invalid("short flag"));
            }
            (name, Some(short))
        }
        None => (spelling, None),
    };
    if name.is_empty() {
        return Err(EntryError::Missing("flag name"));
    }
    Ok(Flag { name, short, arity })
}

fn parse_entry(line: &'static str) -> Result<Entry, EntryError> {
    let mut fields = line.split('\t');
    let kind = match fields.next().ok_or(EntryError::Missing("entry kind"))? {
        "absent" => Kind::Absent,
        "command" => Kind::Command,
        "flag" => Kind::Flag,
        "unlisted" => Kind::Unlisted,
        "scope" => Kind::UnscopedSearch,
        "syntax" => Kind::Syntax,
        _ => return Err(EntryError::Invalid("entry kind")),
    };
    let command = fields
        .next()
        .filter(|path| !path.trim().is_empty())
        .ok_or(EntryError::Missing("command"))?;
    let reason = match fields.next().ok_or(EntryError::Missing("reason"))? {
        "-" => "",
        "W1" => "needs a local git checkout",
        "W2" => "needs an interactive terminal",
        "W3" => "needs a browser or device OAuth flow",
        "W4" => "needs a local credential store",
        "W5" => "needs a browser or local application",
        "W6" => "needs a long-lived invocation",
        "W7" => "needs a dev tunnel or websocket",
        "W8" => "needs a local filesystem",
        "W8-upload" => "needs local file access",
        "W10" => "needs redirects to rotating storage hosts",
        "W12" => "needs local executable support",
        "W13" => "needs a local configuration store",
        "W14" => "needs a host-shell completion hook",
        "B1" => "not built",
        "R1" => "For versions, read CHANGELOG.md with gh repo read-file.",
        "X1" | "X2" | "X3" | "X4" | "X5" | "X6" | "X7" => "by policy",
        _ => return Err(EntryError::Invalid("reason")),
    };
    let flags = fields
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .map(parse_flag)
        .collect::<Result<_, _>>()?;
    let parsing = match fields.next() {
        None | Some("") => Parsing::Flags,
        Some("pass-through") => Parsing::PassThrough,
        Some("no-positionals") => Parsing::NoPositionals,
        Some(_) => return Err(EntryError::Invalid("parsing mode")),
    };
    let entry = Entry {
        command,
        kind,
        reason,
        flags,
        parsing,
        aliases: fields.next().unwrap_or_default(),
        inherited: fields.next().unwrap_or_default(),
    };
    if fields.next().is_some() {
        return Err(EntryError::ExtraColumn);
    }
    Ok(entry)
}

#[derive(Debug)]
pub(crate) struct RegistryError {
    line: usize,
    error: EntryError,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unavailable.tsv line {}: {}", self.line, self.error)
    }
}

fn parse_registry(text: &'static str) -> Result<Vec<Entry>, RegistryError> {
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            parse_entry(line).map_err(|error| RegistryError {
                line: index + 1,
                error,
            })
        })
        .collect()
}

pub(crate) fn entries() -> Result<std::slice::Iter<'static, Entry>, &'static RegistryError> {
    static REGISTRY: std::sync::LazyLock<Result<Vec<Entry>, RegistryError>> =
        std::sync::LazyLock::new(|| parse_registry(include_str!("unavailable.tsv")));
    REGISTRY.as_ref().map(|entries| entries.iter())
}

fn invalid_registry(reason: &str) -> Command {
    Command::new("gh")
        .disable_help_flag(true)
        .arg_required_else_help(true)
        .override_usage(reason.to_owned())
        .override_help(reason.to_owned())
}

fn absent(name: &'static str) -> Command {
    Command::new(name)
        .hide(true)
        .disable_help_flag(true)
        .disable_help_subcommand(true)
}

fn node<'a>(root: &'a mut Command, path: &'static str) -> Option<(&'a mut Command, bool)> {
    let mut command = root;
    let mut existing = true;
    for word in path.split_whitespace() {
        existing = command.find_subcommand(word).is_some();
        if !existing {
            *command = std::mem::take(command).subcommand(absent(word));
        }
        command = command.find_subcommand_mut(word)?;
    }
    Some((command, existing))
}

fn flag_arg(flag: Flag) -> Arg {
    let mut arg = Arg::new(flag.name)
        .long(flag.name)
        .hide(true)
        .overrides_with(flag.name);
    arg = match flag.arity {
        Arity::Boolean => arg
            .action(clap::ArgAction::SetTrue)
            .value_parser(
                clap::builder::PossibleValuesParser::new([
                    "1", "t", "T", "true", "TRUE", "True", "0", "f", "F", "false", "FALSE", "False",
                ])
                .map(|value| matches!(value.as_str(), "1" | "t" | "T" | "true" | "TRUE" | "True")),
            )
            .num_args(0..=1)
            .require_equals(true)
            .default_missing_value("true"),
        Arity::Value => arg.num_args(1).allow_hyphen_values(true),
    };
    if let Some(short) = flag.short {
        arg = arg.short(short);
    }
    arg
}

fn required_globals(mut command: Command, inherited: &[&str], path: &str) -> Command {
    let required: Vec<_> = command
        .get_arguments()
        .filter(|arg| {
            arg.is_required_set()
                && (arg.is_global_set() || inherited.contains(&arg.get_id().as_str()))
        })
        .map(|arg| arg.get_id().clone())
        .collect();
    if !required.is_empty() {
        let usage = command
            .clone()
            .bin_name(format!("gh {path}"))
            .render_usage()
            .to_string();
        command =
            command.override_usage(usage.strip_prefix("Usage: ").unwrap_or(&usage).to_owned());
        // Clap validates required flags before propagating globals, so validate these from completed ArgMatches.
        for id in required {
            command = command.mut_arg(id, |arg| arg.required(false));
        }
    }
    command
}

fn below(path: &str, ancestor: &str) -> bool {
    path.strip_prefix(ancestor)
        .is_some_and(|tail| tail.starts_with(' '))
}

fn exclusion_help<'a>(entries: impl Iterator<Item = &'a Entry>) -> String {
    let mut help = String::new();
    let mut jq = false;
    for entry in entries {
        let path = entry.command;
        match entry.kind {
            Kind::Absent | Kind::Syntax => {}
            Kind::Command => help.push_str(&format!("  gh {path} ({})\n", entry.reason)),
            Kind::Flag | Kind::Unlisted => {
                for &flag in &entry.flags {
                    let name = flag.name;
                    jq |= name == "jq";
                    let short = flag
                        .short
                        .map_or(String::new(), |short| format!("/-{short}"));
                    help.push_str(&format!("  gh {path} --{name}{short} ({})\n", entry.reason));
                }
            }
            Kind::UnscopedSearch => {
                let scope = if path == "search repos" {
                    "--owner"
                } else {
                    "--owner or -R"
                };
                help.push_str(&format!("  gh {path} without {scope} ({})\n", entry.reason));
            }
        }
    }
    if jq {
        help.push_str("Pipe the output to jq instead of --jq.\n");
    }
    if help.is_empty() {
        help
    } else {
        format!("Not available in this environment:\n{help}")
    }
}

fn complete(mut command: Command, entries: &[&Entry], existing: bool) -> Command {
    let mut parsing = &Parsing::Flags;
    for entry in entries {
        command = command.aliases(entry.aliases.split_whitespace());
        match entry.parsing {
            Parsing::Flags => {}
            Parsing::PassThrough | Parsing::NoPositionals => parsing = &entry.parsing,
        }
        match entry.kind {
            Kind::Unlisted => continue,
            Kind::Absent => {
                parsing = &Parsing::PassThrough;
                command = command.override_help(format!("{}\n", message(entry, "")));
            }
            Kind::Command | Kind::Flag | Kind::UnscopedSearch | Kind::Syntax => {}
        }
        for &flag in &entry.flags {
            if command.get_arguments().any(|arg| arg.get_id() == flag.name) {
                continue;
            }
            if flag.short == Some('h') {
                command = command
                    .disable_help_flag(true)
                    .arg(Arg::new("help").long("help").action(clap::ArgAction::Help));
            }
            let inherited = entry
                .inherited
                .split_whitespace()
                .any(|name| name == flag.name);
            command = command.arg(flag_arg(flag).global(inherited));
        }
    }
    if existing {
        return command;
    }
    command = command
        .disable_help_flag(true)
        .disable_help_subcommand(true);
    if command.get_arguments().any(|arg| arg.get_id() == "help") {
        command = command.mut_arg("help", |arg| {
            arg.action(clap::ArgAction::SetTrue)
                .num_args(0..=1)
                .require_equals(true)
                .default_missing_value("true")
        });
    } else {
        let short = (!command
            .get_arguments()
            .any(|arg| arg.get_short() == Some('h')))
        .then_some('h');
        command = command.arg(flag_arg(Flag {
            name: "help",
            short,
            arity: Arity::Boolean,
        }));
    }
    match parsing {
        Parsing::Flags => command.arg(Arg::new("arguments").hide(true).num_args(0..)),
        Parsing::PassThrough => command.arg(
            Arg::new("arguments")
                .hide(true)
                .num_args(0..)
                .allow_hyphen_values(true)
                .trailing_var_arg(true),
        ),
        Parsing::NoPositionals => command,
    }
}

/// Clap names a command's full path in `bin_name` just before it expands the command, and sets
/// `display_name` only then. `register` puts the same path there for help rendered without parsing.
fn path_of(command: &Command) -> String {
    let name = command.get_bin_name().unwrap_or_default();
    name.strip_prefix("gh ").unwrap_or(name).to_owned()
}

fn absent_names(group: &Command) -> String {
    let names: Vec<_> = group
        .get_subcommands()
        .filter(|command| command.is_hide_set())
        .map(Command::get_name)
        .collect();
    if names.is_empty() {
        String::new()
    } else {
        format!("Not available here: {}.", names.join(", "))
    }
}

pub(crate) fn expand(shell: Command, supported: fn(&str) -> Option<Command>) -> Command {
    let path = path_of(&shell);
    let mut own = Vec::new();
    let mut inherited = Vec::new();
    let entries = match entries() {
        Ok(entries) => entries,
        Err(reason) => return invalid_registry(&reason.to_string()),
    };
    for entry in entries {
        if entry.command == path {
            own.push(entry);
        } else if below(&path, entry.command) {
            inherited.extend(entry.inherited.split_whitespace());
        }
    }
    let supported = supported(&path);
    let existing = supported.is_some();
    let Some(command) = supported.or_else(|| {
        let name = own.first()?.command.split_whitespace().next_back()?;
        Some(absent(name))
    }) else {
        return shell;
    };
    let command = complete(command, &own, existing);
    let exclusions = exclusion_help(own.into_iter());
    let help = match command.get_after_help() {
        Some(own) if !exclusions.is_empty() => format!("{own}\n\n{exclusions}"),
        Some(own) => own.to_string(),
        None => exclusions,
    };
    let command = command.after_help(help);
    let mut command =
        required_globals(command, &inherited, &path).display_order(shell.get_display_order());
    if let (Some(name), Some(display)) = (shell.get_bin_name(), shell.get_display_name()) {
        command = command
            .bin_name(name.to_owned())
            .display_name(display.to_owned());
    }
    for global in shell.get_arguments() {
        if command
            .get_arguments()
            .all(|arg| arg.get_id() != global.get_id())
        {
            command = command.arg(global.clone());
        }
    }
    command
}

fn defer(parent: &mut Command, prefix: &str, expand: fn(Command) -> Command) {
    for command in parent.get_subcommands_mut() {
        let path = format!("{prefix} {}", command.get_name());
        *command = if command.has_subcommands() {
            defer(command, &path, expand);
            let names = absent_names(command);
            std::mem::take(command).after_help(names)
        } else {
            std::mem::take(command).bin_name(path).defer(expand)
        };
    }
}

pub(crate) fn register(mut root: Command, expand: fn(Command) -> Command) -> Command {
    let entries = match entries() {
        Ok(entries) => entries,
        Err(reason) => return invalid_registry(&reason.to_string()),
    };
    let mut groups = std::collections::BTreeMap::new();
    for entry in entries {
        groups
            .entry(entry.command)
            .or_insert_with(Vec::new)
            .push(entry);
    }
    let mut groups = groups.into_iter().peekable();
    while let Some((path, entries)) = groups.next() {
        let parent = groups.peek().is_some_and(|(next, _)| below(next, path));
        let Some((command, existing)) = node(&mut root, path) else {
            return invalid_registry(&format!("cannot register gh {path}"));
        };
        if parent || command.has_subcommands() {
            *command = complete(std::mem::take(command), &entries, existing);
        } else {
            for entry in &entries {
                *command = std::mem::take(command).aliases(entry.aliases.split_whitespace());
            }
        }
    }
    defer(&mut root, "gh", expand);
    let names = absent_names(&root);
    root.after_help(names)
}

fn message(entry: &Entry, subject: &str) -> String {
    let Entry {
        command, reason, ..
    } = entry;
    match entry.kind {
        Kind::Absent if reason.is_empty() => format!("gh {command}: not available here."),
        Kind::Absent => format!("gh {command}: not available here. {reason}"),
        Kind::Command | Kind::Flag | Kind::Unlisted | Kind::UnscopedSearch | Kind::Syntax => {
            format!("gh {command}{subject}: not available in this environment ({reason})")
        }
    }
}

/// The refusal `words` earn as a command, or `None` when they name one that works or none at all.
pub(crate) fn named(root: &Command, words: &[&str]) -> Option<Usage> {
    let mut command = root;
    let mut path = Vec::new();
    for word in words {
        let Some(next) = command.find_subcommand(word) else {
            break;
        };
        path.push(next.get_name());
        command = next;
    }
    let path = path.join(" ");
    let mut entries = match entries() {
        Ok(entries) => entries,
        Err(reason) => return Some(Usage::new(reason.to_string())),
    };
    entries
        .find(|entry| entry.command == path && matches!(entry.kind, Kind::Absent | Kind::Command))
        .map(|entry| Usage::new(message(entry, "")))
}

pub(crate) fn selected(matches: &ArgMatches) -> (Vec<&str>, &ArgMatches) {
    let mut current = matches;
    let mut words = Vec::new();
    while let Some((name, child)) = current.subcommand() {
        words.push(name);
        current = child;
    }
    (words, current)
}

pub(crate) fn refusal(matches: &ArgMatches) -> Option<Usage> {
    let (words, current) = selected(matches);
    let command = words.join(" ");
    let entries = match entries() {
        Ok(entries) => entries,
        Err(reason) => return Some(Usage::new(reason.to_string())),
    };
    for entry in entries.filter(|entry| entry.command == command) {
        match entry.kind {
            Kind::Syntax | Kind::Unlisted | Kind::UnscopedSearch => {}
            Kind::Absent | Kind::Command => return Some(Usage::new(message(entry, ""))),
            Kind::Flag => {
                for &flag in &entry.flags {
                    if matches!(
                        current.value_source(flag.name),
                        Some(clap::parser::ValueSource::CommandLine)
                    ) {
                        return Some(Usage::new(message(entry, &format!(" --{}", flag.name))));
                    }
                }
            }
        }
    }
    None
}

#[test]
fn native_malformed_registry_rows_fail_the_whole_inventory_with_the_line_and_cause() {
    for (text, cause) in [
        ("command\ta\tW1\nflag", EntryError::Missing("command")),
        ("command\ta\tW1\nflag\tb", EntryError::Missing("reason")),
        (
            "command\ta\tW1\nflag\tb\tW1\tweb:bool json",
            EntryError::Missing("flag arity"),
        ),
        (
            "command\ta\tW1\nflag\tb\tW1\tweb:other",
            EntryError::Invalid("flag arity"),
        ),
    ] {
        assert!(matches!(
            parse_registry(text),
            Err(RegistryError { line: 2, error }) if error == cause
        ));
    }
}
