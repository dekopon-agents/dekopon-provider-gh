//! GitHub-CLI-shaped command words over this provider's own `gh.*` capabilities.
//!
//! This is a command-line program, not a client. It owns a fixed subcommand vocabulary with `gh`-CLI
//! spellings and maps each one onto exactly one `gh.*` capability, returning a
//! `CommandInvocation` the broker then authorizes on the identical path a direct
//! `gh.pull-request.read --number 7` takes — same constraint set, same Cedar decision, same
//! credential injection. Rewriting proposes; it never grants.
//!
//! The command tree is declared once as a [`Command`] and parsed by the SDK's `clap` layer, so
//! `gh --help` and `gh pr view --help` render on stdout at status 0, `gh bogus` and `gh pr view`
//! (missing its number) render clap's own usage error on stderr at status 2, and only a
//! well-formed argv reaches `dispatch`. Every subcommand names its capability through the
//! `ids::*` constants `lib.rs` builds the manifest from, so a capability renamed there and
//! forgotten here is a build error rather than an exit code a model discovers mid-session.
//!
//! Unsupported flags refuse rather than silently changing the meaning of a command.
//! Rendering and closed JSON field selection are introduced alongside the output handlers.
//!
//! Every `gh.*` capability remains directly invocable as a command word
//! (`gh.pull-request.read --owner o --repo r --number 7`) with none of this involved.

use crate::error::ProviderError;
use clap::{
    self, Arg, ArgAction, ArgGroup, ArgMatches, Command, CommandFactory, FromArgMatches, Parser,
};
use dekopon_provider_sdk::provider::{Proposal, Usage};
use dekopon_provider_sdk::{SecretDrn, SecretUseProposal};
use serde_json::{Map, Value, json};

use crate::ids;

const BRANCH_HELP: &str = "Use a branch name of 1–256 bytes without refs/. Read the SHA with gh api repos/example-org/example-config/branches/main (gh.branch.read).
  gh repo create-branch proposals/theme -R example-org/example-config --from 0123456789abcdef0123456789abcdef01234567
Next, pipe files to gh repo commit.";

const COMMIT_HELP: &str = r#"Pipe 1–100 distinct paths (up to 1024 bytes each) as JSON up to 4 MiB. UTF-8 content up to 64 KiB per file and 512 KiB total.
Writes default to mode 100644. Set "mode":"100755" or editing a script drops its executable bit.
  echo '{"files":[{"path":"theme","content":"dark"},{"path":"old","delete":true}]}' | gh repo commit -R example-org/example-config --branch proposals/theme --message "Change theme"
Next, open a pull request with gh pr create."#;

const PULL_USAGE: &str = "gh pr create -R OWNER/REPO --base BASE --head HEAD --title TEXT (--body TEXT | --body-file -) [--draft]";

const PULL_HELP: &str = "Name both branches (1–256 bytes, no refs/). There is no local checkout. The whole JSON request must fit 16 KiB including escaping.
  gh pr create -R example-org/example-config -B main -H proposals/theme -t 'Change theme' -b 'Use dark mode'
Next, use the returned number with gh pr view NUMBER -R example-org/example-config.";

macro_rules! api_routes {
    () => {
        "user, users/LOGIN, repos/O/R/branches, repos/O/R/branches/BRANCH, repos/O/R/commits/REF"
    };
}

const API_LIMITS: &str = concat!("REST routes, one GET each: ", api_routes!(), ".
repos/O/R/branches (gh.branch.read) lists each branch's name, commit.sha and protected. ?per_page= takes 1 to 100, 30 if omitted; stderr gives the command for the next page when there is one. Quote a route that has a query:
  gh api 'repos/example-org/example-config/branches?per_page=100'
repos/O/R/branches/BRANCH, under the same grant, has the branch's last commit with its author and date.

Only graphql takes -f, -F, --input, --paginate, --slurp and --silent; other routes refuse them as not available in this environment.
graphql: a request is at most 64 KiB. -F reads no @file except query=@- (the piped document) and fills in no {owner} or {repo}.
--paginate: the query declares $endCursor and selects pageInfo{hasNextPage endCursor}. Pass after:$endCursor to the connection. Each page costs one POST. Only the outermost list pages; a longer list inside each row is cut, and only its totalCount shows it.

Open pull requests and their reviews:
  gh api graphql --paginate -F owner=OWNER -F name=REPO -f query='query($owner:String!,$name:String!,$endCursor:String){repository(owner:$owner,name:$name){pullRequests(first:50,states:OPEN,after:$endCursor){nodes{number isDraft reviewDecision reviewRequests(first:100){totalCount nodes{requestedReviewer{__typename ... on User{login} ... on Team{slug}}}} reviews(first:100){totalCount nodes{state author{__typename login}}}} pageInfo{hasNextPage endCursor}}}}'
reviewRequests is who has been asked; a null requestedReviewer is a team this credential can't see. Reviews by a User are the human ones. reviewDecision is whether the branch's rules still require an approval.");

const DIFF_HELP: &str = r"Prints the diff as text. A diff over 192 KiB is cut at a file boundary (a first file alone over that is shown in part), and stderr says what is missing and how to read it.
When the repository has an AGENTS.md, CLAUDE.md or REVIEW.md in its root or in a folder above a changed file, stderr names each one with its size at the base commit and the command to read it: read them before judging the change. The lookup makes it three requests; if it fails, the diff still prints and stderr says why.
Examples:
  gh pr diff 12 -R o/r | head -n 200
  gh pr diff 12 -R o/r | rg '^\+.*TODO'
  gh pr diff 12 -R o/r --name-only | wc -l";

const READ_ERRORS: &str = "Try gh repo read-dir src -R o/r or gh repo read-file README.md -R o/r. Each costs one GET.
A path GitHub doesn't find costs one more request, a lookup of the repository, and the error says which:
  \"HTTP 404: OWNER/REPO is visible to this credential, but path P is not at ref R (default branch B)\", or \"... is not on the default branch B\" without --ref: the path or the ref is wrong.
  \"HTTP 404: this credential does not see repository OWNER/REPO\": the owner or name is wrong, or the credential has no access to it.
  \"HTTP 404: not found, or not visible to this credential; the repository lookup that would tell which failed: REASON\": REASON says why.
\"endpoint GET /repos/... returned an invalid resource: field F ...\": GitHub's reply lacked or mangled field F.";

const API_HELP: &str = "gh api supports opt-in GraphQL queries and mutations and REST reads of user, users/LOGIN, repos/OWNER/REPO/branches, repos/OWNER/REPO/branches/BRANCH, and repos/OWNER/REPO/commits/REF; no raw REST passthrough.
--jq filters JSON locally without extra requests. Use @tsv or @csv for rows.
env, now, $ENV, input, inputs, IN, INDEX and tostream are unavailable.
  gh pr view 7 -R octo/hello --json title --jq .title";

/// Runs one `gh …` argv the way the upstream tool would.
///
/// `argv` holds only the arguments after the command word: the broker selects the declaring
/// provider by the word before the guest runs and carries it in its own protocol field, so
/// `gh pr view 7` arrives as `["pr", "view", "7"]`.
pub struct GhArgs(ArgMatches, Option<Usage>);
impl CommandFactory for GhArgs {
    fn command() -> Command {
        tree()
    }
    fn command_for_update() -> Command {
        tree()
    }
}
impl FromArgMatches for GhArgs {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error> {
        let (words, given) = crate::unavailable::selected(matches);
        if let [group @ .., "help"] = words.as_slice() {
            return help(matches, group, given);
        }
        let external = crate::unavailable::refusal(matches);
        validate_supported_arguments(matches, external.as_ref())?;
        if external.is_none()
            && let Some((name, _)) = matches.subcommand()
            && let Some(text) = pure_text(name)
        {
            Command::new("gh")
                .override_help(format!("{text}\n"))
                .try_get_matches_from(["gh", "--help"])?;
        }
        Ok(Self(matches.clone(), external))
    }
    fn from_arg_matches_mut(matches: &mut ArgMatches) -> Result<Self, clap::Error> {
        Self::from_arg_matches(matches)
    }
    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
    fn update_from_arg_matches_mut(&mut self, matches: &mut ArgMatches) -> Result<(), clap::Error> {
        self.update_from_arg_matches(matches)
    }
}
impl Parser for GhArgs {}

fn validate_supported_arguments(
    matches: &ArgMatches,
    refusal: Option<&Usage>,
) -> Result<(), clap::Error> {
    let (words, given) = crate::unavailable::selected(matches);
    let selected = words.join(" ");
    if selected == "pr create" {
        if refusal.is_some() {
            return Ok(());
        }
        if !["repo", "base", "head", "title"]
            .iter()
            .all(|key| given.contains_id(key))
            || !(given.contains_id("body") || given.contains_id("body-file"))
        {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::MissingRequiredArgument,
                "name --base and --head because there is no local checkout; supply -R OWNER/REPO, --title and either --body or --body-file -\n",
            ));
        }
    }
    let Some(leaf) = supported_leaf(&selected) else {
        return Ok(());
    };
    if leaf
        .command()
        .get_arguments()
        .all(|arg| !arg.is_required_set() || given.contains_id(arg.get_id().as_str()))
    {
        return Ok(());
    }
    let mut grammar = supported_tree(Some(&selected));
    grammar.build();
    let command = words.iter().fold(&grammar, |command, name| {
        command.find_subcommand(name).unwrap_or(command)
    });
    let missing: Vec<_> = command
        .get_arguments()
        .filter(|arg| arg.is_required_set() && !given.contains_id(arg.get_id().as_str()))
        .map(ToString::to_string)
        .collect();
    Err(command.clone().bin_name(format!("gh {selected}")).error(
        clap::error::ErrorKind::MissingRequiredArgument,
        format!(
            "the following required arguments were not provided:\n  {}",
            missing.join("\n  ")
        ),
    ))
}

pub(crate) fn propose(args: GhArgs, stdin_piped: bool) -> Result<Proposal<crate::Gh>, Usage> {
    if let Some(refusal) = args.1 {
        return Err(refusal);
    }
    let secret = args.0.get_one::<SecretDrn>("secret").cloned();
    let (capability, input) =
        dispatch(args.0, stdin_piped).map_err(|error| Usage::new(error.message().to_owned()))?;
    let proposal = crate::typed::proposal(capability, input);
    Ok(match secret {
        Some(secret) => proposal.with_secret_use(SecretUseProposal::HttpBearer { secret }),
        None => proposal,
    })
}

/// A usage failure the shell reports to the model verbatim.
fn usage(message: impl Into<String>) -> ProviderError {
    ProviderError::new("usage", message)
}

// ---------------------------------------------------------------------------
// The command tree
// ---------------------------------------------------------------------------

/// The whole `gh` surface by name, rebuilt on every call; clap expands only the command it parses.
///
/// A command word runs in a fresh store under a fuel bound, so there is no process-lifetime
/// static to construct this into; the bound is what caps the work.
///
/// `help` is declared here because clap's own renders a page for a command that isn't available,
/// where running that command refuses. Turning clap's off reaches every group, so each gets one.
fn tree() -> Command {
    let mut root = surface()
        .disable_help_subcommand(true)
        .subcommand(help_command());
    for group in root
        .get_subcommands_mut()
        .filter(|command| command.has_subcommands() && !command.is_hide_set())
    {
        *group = std::mem::take(group).subcommand(help_command());
    }
    root
}

fn help_command() -> Command {
    Command::new("help")
        .about("Print this message or the help of the given subcommand(s)")
        .disable_help_flag(true)
        .arg(
            Arg::new("command")
                .value_name("COMMAND")
                .num_args(0..)
                .allow_hyphen_values(true)
                .trailing_var_arg(true)
                .help("Print help for the subcommand(s)"),
        )
}

fn surface() -> Command {
    crate::unavailable::register(supported_tree(None), |shell| {
        crate::unavailable::expand(shell, |path| supported_leaf(path).map(Leaf::command))
    })
}

fn help(matches: &ArgMatches, group: &[&str], given: &ArgMatches) -> Result<GhArgs, clap::Error> {
    let words: Vec<_> = group
        .iter()
        .copied()
        .chain(
            given
                .get_many::<String>("command")
                .into_iter()
                .flatten()
                .map(String::as_str),
        )
        .collect();
    let surface = surface();
    let refusal = crate::unavailable::named(&surface, &words);
    if refusal.is_some() {
        return Ok(GhArgs(matches.clone(), refusal));
    }
    surface
        .no_binary_name(true)
        .try_get_matches_from(std::iter::once("help").chain(words))
        .map(|matches| GhArgs(matches, None))
}

pub(crate) struct Leaf {
    pub name: &'static str,
    pub about: &'static str,
    pub grammar: fn(Command) -> Command,
}

impl Leaf {
    fn shell(&self) -> Command {
        Command::new(self.name).about(self.about)
    }

    fn command(&self) -> Command {
        (self.grammar)(self.shell())
    }
}

enum Node {
    Group {
        name: &'static str,
        about: &'static str,
        leaves: &'static [Leaf],
    },
    Leaf(Leaf),
}

const RELEASE_EXAMPLE: &str = "gh release list -R example/widget -L 11 --json tagName,publishedAt";

const SURFACE: &[Node] = &[
    Node::Leaf(Leaf {
        name: "api",
        about: "Read a finite REST route or run GraphQL queries and mutations with full credential permissions (not yet limited by operation or repository)",
        grammar: |command| {
            command
                .after_help(API_LIMITS)
                .arg(jq_arg().conflicts_with_all(["silent", "slurp"]))
                .arg(
                    Arg::new("field")
                        .short('F')
                        .long("field")
                        .action(ArgAction::Append)
                        .value_name("KEY=VALUE")
                        .help("GraphQL field with type conversion"),
                )
                .arg(
                    Arg::new("raw-field")
                        .short('f')
                        .long("raw-field")
                        .action(ArgAction::Append)
                        .value_name("KEY=VALUE")
                        .help("GraphQL string field"),
                )
                .arg(
                    Arg::new("input")
                        .long("input")
                        .conflicts_with_all(["field", "raw-field"])
                        .value_name("-")
                        .help("Read piped GraphQL JSON"),
                )
                .arg(
                    Arg::new("paginate")
                        .long("paginate")
                        .conflicts_with("input")
                        .action(ArgAction::SetTrue)
                        .help("Repeat the GraphQL operation with each endCursor"),
                )
                .arg(
                    Arg::new("slurp")
                        .long("slurp")
                        .requires("paginate")
                        .action(ArgAction::SetTrue)
                        .help("Collect GraphQL pages into an array"),
                )
                .arg(
                    Arg::new("silent")
                        .long("silent")
                        .action(ArgAction::SetTrue)
                        .help("Suppress response body"),
                )
                .arg(Arg::new("route").required(true).value_name("ROUTE"))
        },
    }),
    Node::Group {
        name: "auth",
        about: "Inspect the broker-bound GitHub credential",
        leaves: AUTH,
    },
    Node::Group {
        name: "pr",
        about: "Work with pull requests",
        leaves: PULL_REQUESTS,
    },
    Node::Group {
        name: "repo",
        about: "Work with repositories",
        leaves: REPOSITORIES,
    },
    Node::Group {
        name: "release",
        about: RELEASE_EXAMPLE,
        leaves: &[Leaf {
            name: "list",
            about: "List release tags and publication times in one GET (alias: ls)",
            grammar: |command| {
                command
                    .arg(repo_arg(true))
                    .arg(limit_arg())
                    .args(json_args())
                    .after_help(format!(
                        "One page in GitHub's order, possibly shorter than requested. Ten gaps need eleven published releases. Skip drafts with a null publishedAt.\nIf the page exceeds 2 MiB or the broker rejects its size, try a smaller -L.\n  {RELEASE_EXAMPLE}\nJSON fields: {}",
                        crate::output::RELEASE
                    ))
            },
        }],
    },
    Node::Group {
        name: "run",
        about: "Inspect Actions runs and jobs",
        leaves: crate::actions_cli::RUNS,
    },
    Node::Group {
        name: "workflow",
        about: "List, inspect, dispatch and change workflow state",
        leaves: crate::actions_cli::WORKFLOWS,
    },
    Node::Group {
        name: "cache",
        about: "Read and delete bounded Actions caches",
        leaves: crate::actions_cli::CACHES,
    },
    Node::Group {
        name: "issue",
        about: "Work with issues",
        leaves: ISSUES,
    },
    Node::Group {
        name: "search",
        about: "Search one owner or repository for code, commits, issues, pull requests or repositories",
        leaves: SEARCHES,
    },
    Node::Leaf(pure(
        "version",
        concat!("dekopon-provider-gh ", env!("CARGO_PKG_VERSION")),
    )),
    Node::Leaf(pure(
        "licenses",
        "Show component licenses (MIT OR Apache-2.0)",
    )),
    Node::Leaf(Leaf {
        name: "actions",
        about: "Show Actions commands and how to search job logs",
        grammar: |command| command.after_help(ACTIONS),
    }),
    Node::Leaf(pure(
        "accessibility",
        "This provider uses plain text and JSON over pipes; it has no interactive terminal or browser.",
    )),
];

fn supported_leaf(path: &str) -> Option<&'static Leaf> {
    let (area, verb) = path
        .split_once(' ')
        .map_or((path, None), |(area, verb)| (area, Some(verb)));
    SURFACE.iter().find_map(|node| match (node, verb) {
        (Node::Leaf(leaf), None) => (leaf.name == area).then_some(leaf),
        (Node::Group { name, leaves, .. }, Some(verb)) if *name == area => {
            leaves.iter().find(|leaf| leaf.name == verb)
        }
        _ => None,
    })
}

/// The supported groups, with every command under them declared by name alone except `complete`.
fn supported_tree(complete: Option<&str>) -> Command {
    let root = Command::new("gh")
        .bin_name("gh")
        .arg(
            Arg::new("secret")
                .long("secret")
                .value_name("DRN")
                .global(true)
                .value_parser(clap::value_parser!(SecretDrn))
                .help("Select a broker-authorized secret DRN; omit to use the default"),
        )
        .about("Narrow GitHub operations, each mapping to exactly one gh.* capability")
        .before_help(API_HELP)
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(true);
    root.subcommands(SURFACE.iter().map(|node| match node {
        Node::Leaf(leaf) if complete == Some(leaf.name) => leaf.command(),
        Node::Leaf(leaf) => leaf.shell(),
        Node::Group {
            name,
            about,
            leaves,
        } => {
            let verb = complete.and_then(|path| path.strip_prefix(name)?.strip_prefix(' '));
            Command::new(*name)
                .about(*about)
                .subcommand_required(true)
                .subcommands(leaves.iter().map(|leaf| {
                    if verb == Some(leaf.name) {
                        leaf.command()
                    } else {
                        leaf.shell()
                    }
                }))
        }
    }))
}

const AUTH: &[Leaf] = &[Leaf {
    name: "status",
    about: "Read quota, token expiration, and scopes",
    grammar: |command| {
        command
            .after_help(
                "One GET reports the quotas shared by this login. Try gh auth status --json limits",
            )
            .args(json_args())
            .arg(
                Arg::new("active")
                    .long("active")
                    .short('a')
                    .action(ArgAction::SetTrue),
            )
    },
}];

const REPOSITORIES: &[Leaf] = &[
    Leaf {
        name: "create-branch",
        about: "Create a branch at a commit in one POST",
        grammar: |command| {
            command
                .arg(Arg::new("name").required(true).value_name("NAME"))
                .arg(repo_arg(true))
                .arg(
                    Arg::new("from")
                        .long("from")
                        .value_name("SHA")
                        .help("Required 40-hex commit SHA"),
                )
                .override_usage("gh repo create-branch NAME -R OWNER/REPO --from SHA")
                .after_help(BRANCH_HELP)
        },
    },
    Leaf {
        name: "commit",
        about: "Commit files from JSON stdin in five requests",
        grammar: |command| {
            command
                .arg(repo_arg(true))
                .arg(
                    Arg::new("branch")
                        .long("branch")
                        .required(true)
                        .value_name("NAME")
                        .help("Existing branch, 1–256 bytes without refs/"),
                )
                .arg(
                    Arg::new("message")
                        .long("message")
                        .required(true)
                        .value_name("TEXT")
                        .help("Commit message, 1–4096 UTF-8 bytes"),
                )
                .after_help(COMMIT_HELP)
        },
    },
    Leaf {
        name: "write-file",
        about: "Provider extension: create or SHA-pinned update of one file",
        grammar: |command| {
            command
                .arg(Arg::new("path").required(true).value_name("PATH"))
                .arg(repo_arg(true))
                .arg(
                    Arg::new("branch")
                        .long("branch")
                        .required(true)
                        .value_name("BRANCH"),
                )
                .arg(
                    Arg::new("message")
                        .long("message")
                        .required(true)
                        .value_name("TEXT"),
                )
                .arg(Arg::new("create").long("create").action(ArgAction::SetTrue))
                .arg(Arg::new("sha").long("sha").value_name("BLOB_SHA"))
                .group(
                    ArgGroup::new("write-mode")
                        .args(["create", "sha"])
                        .required(true),
                )
                .arg(
                    Arg::new("body-file")
                        .long("body-file")
                        .required(true)
                        .help(format!(
                            "Pipe up to {} bytes of file content",
                            crate::MAX_BODY_IN_BYTES
                        ))
                        .value_parser(["-"]),
                )
        },
    },
    Leaf {
        name: "read-file",
        about: "Print one file at a branch, tag or commit; no clone needed",
        grammar: |command| {
            command
                .arg(Arg::new("path").required(true).value_name("PATH"))
                .arg(repo_arg(true))
                .arg(Arg::new("ref").long("ref").value_name("REF"))
                .arg(
                    Arg::new("allow-escape-sequences")
                        .long("allow-escape-sequences")
                        .num_args(0..=1)
                        .default_missing_value("true")
                        .default_value("false")
                        .require_equals(true)
                        .value_parser(clap::value_parser!(bool)),
                )
                .args(json_args())
                .after_help(READ_ERRORS)
        },
    },
    Leaf {
        name: "read-dir",
        about: "List one directory at a branch, tag or commit; no clone needed",
        grammar: |command| {
            command
                .arg(
                    Arg::new("path")
                        .value_name("PATH")
                        .help("Omit PATH or use . to list the repository root."),
                )
                .arg(repo_arg(true))
                .arg(Arg::new("ref").long("ref").value_name("REF"))
                .args(json_args())
                .after_help(READ_ERRORS)
        },
    },
    Leaf {
        name: "list",
        about: "List public repositories for a named owner",
        grammar: |command| {
            command
                .arg(Arg::new("owner").required(true).value_name("OWNER"))
                .arg(limit_arg())
                .args(json_args())
                .args(crate::qualifiers::repo_args())
                .after_help("Try gh repo list example-org -L 50. Up to ten requests. Only public repositories are available.")
        },
    },
    Leaf {
        name: "view",
        about: "Read repository metadata: default branch, visibility, flags",
        grammar: |command| {
            command
                .arg(Arg::new("slug").value_name("OWNER/REPO").required(true))
                .args(json_args())
        },
    },
];

const ACTIONS: &str = concat!(
    "GitHub Actions: gh run list/view/cancel/rerun/delete, gh workflow list/view/run/enable/disable, gh cache list/delete.\n",
    "Search failed jobs: gh run view 7 -R octo/hello --log-failed | grep FAILED\n",
    "Use --log for all jobs. Both print job-labelled lines from the end (gh.actions.logs.read, 32 requests shared). ",
    "Follow stderr commands with --log-cursor for earlier lines or --job for unread jobs.\n",
    "A failed check: read the gh-red-check skill before you call a test flaky or rerun a job."
);

fn pure_text(name: &str) -> Option<&'static str> {
    match name {
        "version" => Some(concat!("dekopon-provider-gh ", env!("CARGO_PKG_VERSION"))),
        "licenses" => Some(concat!(
            include_str!("../LICENSE-MIT"),
            "\n",
            include_str!("../LICENSE-APACHE")
        )),
        "actions" => Some(ACTIONS),
        "accessibility" => Some(
            "This provider uses plain text and JSON over pipes; it has no interactive terminal or browser.",
        ),
        _ => None,
    }
}

const fn pure(name: &'static str, about: &'static str) -> Leaf {
    Leaf {
        name,
        about,
        grammar: |command| command,
    }
}

const CODE_SEARCH_LIMITS: &str =
    "GitHub indexes only the default branch, so changes unique to a pull request won't appear.
GitHub allows 10 code searches per minute for the whole account.";

const SEARCHES: &[Leaf] = &[
    Leaf {
        name: "prs",
        about: "Search pull requests",
        grammar: |command| search(command, "prs"),
    },
    Leaf {
        name: "issues",
        about: "Search issues",
        grammar: |command| search(command, "issues"),
    },
    Leaf {
        name: "repos",
        about: "Search one owner's repositories",
        grammar: |command| search(command, "repos"),
    },
    Leaf {
        name: "code",
        about: "Search code on default branches",
        grammar: |command| search(command, "code"),
    },
    Leaf {
        name: "commits",
        about: "Search commits by words or author",
        grammar: |command| search(command, "commits"),
    },
];

fn search(command: Command, verb: &str) -> Command {
    let (words, example) = match verb {
        "prs" => (
            "Words to find; optional",
            "gh search prs --owner example-org --state open",
        ),
        "issues" => (
            "Words to find; optional",
            "gh search issues --owner example-org --state open",
        ),
        "repos" => (
            "Words to find; optional",
            "gh search repos --owner example-org",
        ),
        "commits" => (
            "Words to find; optional with --author",
            "gh search commits --owner example-org --author octocat",
        ),
        _ => (
            "Words to find",
            "gh search code parse_config --owner example-org",
        ),
    };
    let limits = if verb == "code" {
        format!("\n{CODE_SEARCH_LIMITS}")
    } else {
        String::new()
    };
    let mut sub = command
        .after_help(format!(
            "Example: {example}\nUsually one request, at most ten.{limits}"
        ))
        .arg(
            Arg::new("query")
                .num_args(1..)
                .value_name("QUERY")
                .help(format!("{words}. {}", crate::qualifiers::query_help())),
        )
        .arg(
            Arg::new("owner")
                .long("owner")
                .value_name("OWNER")
                .action(ArgAction::Append)
                .value_delimiter(',')
                .help("The one user or organization to search"),
        )
        .arg(limit_arg())
        .args(json_args());
    if verb != "repos" {
        sub = sub.arg(repo_arg(false));
    }
    if matches!(verb, "prs" | "issues") {
        sub = sub.arg(
            Arg::new("state")
                .long("state")
                .value_parser(["open", "closed"]),
        );
    }
    if matches!(verb, "prs" | "issues" | "commits") {
        sub = sub.arg(Arg::new("author").long("author").value_name("LOGIN"));
    }
    let command_name = format!("search {verb}");
    sub.args(crate::qualifiers::args(&command_name))
}

const PULL_REQUESTS: &[Leaf] = &[
    Leaf {
        name: "create",
        about: "Open a same-repository pull request in one POST",
        grammar: |command| {
            command
                .arg(repo_arg(false))
                .arg(
                    Arg::new("base")
                        .long("base")
                        .short('B')
                        .value_name("BASE")
                        .help("Target branch"),
                )
                .arg(
                    Arg::new("head")
                        .long("head")
                        .short('H')
                        .value_name("HEAD")
                        .help("Source branch in the same repository"),
                )
                .arg(
                    Arg::new("title")
                        .long("title")
                        .short('t')
                        .value_name("TEXT")
                        .allow_hyphen_values(true)
                        .help("Title, 1–4096 UTF-8 bytes"),
                )
                .args(body("Body text"))
                .arg(
                    Arg::new("draft")
                        .long("draft")
                        .short('d')
                        .action(ArgAction::SetTrue)
                        .help("Open as a draft"),
                )
                .override_usage(PULL_USAGE)
                .after_help(PULL_HELP)
        },
    },
    Leaf {
        name: "list",
        about: "List pull requests",
        grammar: |command| {
            command
                .arg(repo_arg(true))
                .arg(
                    Arg::new("state")
                        .long("state")
                        .short('s')
                        .value_name("STATE")
                        .value_parser(["open", "closed", "merged", "all"])
                        .help("open, closed, merged or all"),
                )
                .arg(
                    Arg::new("author")
                        .long("author")
                        .short('A')
                        .value_name("LOGIN")
                        .help("Match author across bounded pages"),
                )
                .arg(limit_arg())
                .args(json_args())
                .args(crate::qualifiers::args("pr list"))
                .after_help(format!("Try gh pr list -R o/r -L 50. Up to ten requests.\n--json has no reviewRequests, reviews or reviewDecision; the review query in gh api --help has them.\nWith --search or --app, --json cannot return {}. Use gh pr view 7 -R o/r --json headRefName (one GET).", crate::list_filters::BRANCH_FIELDS.join(", ")))
        },
    },
    Leaf {
        name: "view",
        about: "Read one pull request's metadata, state, and head/base",
        grammar: |command| {
            command
                .arg(
                    Arg::new("comments")
                        .long("comments")
                        .short('c')
                        .num_args(0..=1)
                        .default_missing_value("true")
                        .default_value("false")
                        .require_equals(true)
                        .value_parser(clap::value_parser!(bool)),
                )
                .arg(number_arg("Pull-request number"))
                .arg(repo_arg(true))
                .args(json_args())
                .after_help(format!(
                    "{}\n--json reviewRequests reports how many requested reviewers it left out.\n--comments shows issue comments only. Use --json reviews for reviews.\nTry gh pr view 7 -R o/r --comments. Two GETs read up to 100 comments.\n--json commits,latestReviews reads up to 100 of each in one POST after the metadata GET. Check stderr for more.",
                    crate::pr_view::linked_help()
                ))
        },
    },
    Leaf {
        name: "diff",
        about: "Read one pull request's unified diff, cut at 192 KiB with a notice",
        grammar: |command| {
            command
                .arg(
                    Arg::new("patch")
                        .long("patch")
                        .num_args(0..=1)
                        .default_missing_value("true")
                        .default_value("false")
                        .require_equals(true)
                        .value_parser(clap::value_parser!(bool)),
                )
                .arg(
                    Arg::new("name-only")
                        .long("name-only")
                        .num_args(0..=1)
                        .default_missing_value("true")
                        .default_value("false")
                        .require_equals(true)
                        .value_parser(clap::value_parser!(bool)),
                )
                .arg(
                    Arg::new("allow-escape-sequences")
                        .long("allow-escape-sequences")
                        .num_args(0..=1)
                        .default_missing_value("true")
                        .default_value("false")
                        .require_equals(true)
                        .value_parser(clap::value_parser!(bool)),
                )
                .arg(
                    Arg::new("exclude")
                        .long("exclude")
                        .short('e')
                        .action(ArgAction::Append)
                        .value_delimiter(','),
                )
                .arg(number_arg("Pull-request number"))
                .arg(repo_arg(true))
                .after_help(DIFF_HELP)
        },
    },
    Leaf {
        name: "checks",
        about: "Read real check runs and statuses at the pull's head",
        grammar: |command| {
            command
                .arg(number_arg("Pull-request number"))
                .arg(repo_arg(true))
                .after_help("Try gh pr checks 7 -R o/r. Up to ten GETs, at most 100 commit statuses. Run it again if the checks changed during the read.")
                .args(json_args())
                .arg(
                    Arg::new("required")
                        .long("required")
                        .hide(true)
                        .action(ArgAction::SetTrue),
                )
        },
    },
    Leaf {
        name: "edit",
        about: "Add or remove pull request labels in order",
        grammar: |command| {
            command
                .arg(
                    Arg::new("pull")
                        .required(true)
                        .value_name("NUMBER|URL")
                        .help("Pull request number with -R, or a GitHub pull request URL"),
                )
                .arg(repo_arg(false))
                .args([
                    ("add-label", "Add labels with gh.pull-request.label-add"),
                    ("remove-label", "Remove labels with gh.pull-request.label-remove"),
                ].map(|(flag, help)| {
                    Arg::new(flag)
                        .long(flag)
                        .help(help)
                        .action(ArgAction::Append)
                        .value_delimiter(',')
                        .value_name("NAME")
                }))
                .after_help(format!(
                    "Repeat one flag or separate names with commas (up to {} names including repeats).
Names match case-insensitively. Writes and receipts keep the first spelling and order.
Names with leading or trailing whitespace are rejected. Keep internal spaces, as in \"needs review\".
One GET verifies the pull request, then at most one write per distinct label. Writes stop at the first failure.
  gh pr edit 7 -R octo/hello --add-label team:blue,ready
  gh pr edit https://github.com/octo/hello/pull/7 --remove-label team:blue",
                    crate::MAX_LABELS
                ))
        },
    },
    Leaf {
        name: "review",
        about: "Submit a review pinned to the verified head SHA",
        grammar: |command| {
            command
                .arg(number_arg("Pull-request number"))
                .arg(repo_arg(true))
                .arg(event_flag("approve", "Submit an APPROVE review"))
                .arg(event_flag("comment", "Submit a COMMENT review"))
                .arg(event_flag(
                    "request-changes",
                    "Submit a REQUEST_CHANGES review",
                ))
                .group(
                    ArgGroup::new("event")
                        .args(["approve", "comment", "request-changes"])
                        .required(true),
                )
                .args(limited_body())
                .arg(match_head_commit())
        },
    },
    Leaf {
        name: "merge",
        about: "Merge one pull request, pinned to the verified head SHA",
        grammar: |command| {
            command
                .arg(number_arg("Pull-request number"))
                .arg(repo_arg(true))
                .arg(event_flag("merge", "Merge with a merge commit"))
                .arg(event_flag("squash", "Squash and merge"))
                .arg(event_flag("rebase", "Rebase and merge"))
                .group(
                    ArgGroup::new("method")
                        .args(["merge", "squash", "rebase"])
                        .required(true),
                )
                .arg(match_head_commit())
                .args(limited_body())
                .arg(Arg::new("subject").long("subject").short('t'))
        },
    },
];

const ISSUES: &[Leaf] = &[
    Leaf {
        name: "view",
        about: "Read one issue with a bounded body",
        grammar: |command| {
            command
                .arg(
                    Arg::new("comments")
                        .long("comments")
                        .short('c')
                        .num_args(0..=1)
                        .default_missing_value("true")
                        .default_value("false")
                        .require_equals(true)
                        .value_parser(clap::value_parser!(bool)),
                )
                .arg(number_arg("Issue number"))
                .arg(repo_arg(true))
                .after_help("Try gh issue view 7 -R o/r --comments. Two GETs read up to 100 comments. Check stderr for more.\nWith --comments and --json, include comments in the field list, e.g. --json title,comments.")
                .args(json_args())
        },
    },
    Leaf {
        name: "list",
        about: "List issues, excluding pull requests",
        grammar: |command| {
            command
                .arg(repo_arg(true))
                .arg(
                    Arg::new("state")
                        .long("state")
                        .short('s')
                        .value_name("STATE")
                        .value_parser(["open", "closed", "all"])
                        .help("open, closed or all"),
                )
                .arg(limit_arg())
                .args(json_args())
                .args(crate::qualifiers::args("issue list"))
                .after_help("Try gh issue list -R o/r -L 50. Up to ten requests.")
        },
    },
    Leaf {
        name: "comment",
        about: "Post one comment on an issue or pull request",
        grammar: |command| {
            command
                .arg(number_arg("Issue or pull-request number"))
                .arg(repo_arg(true))
                .args(limited_body())
                .args(
                    ["edit-last", "delete-last", "yes", "create-if-none"].map(|flag| {
                        Arg::new(flag)
                            .long(flag)
                            .num_args(0..=1)
                            .default_missing_value("true")
                            .default_value("false")
                            .require_equals(true)
                            .value_parser(clap::value_parser!(bool))
                    }),
                )
                .after_help("gh issue comment 7 -R octo/hello --edit-last --create-if-none --body 'Checks passed'
Up to 10 lookups and one mutation. The receipt reports action as edited or created. On exit 5, read the comments before posting again.")
        },
    },
];

fn jq_arg() -> Arg {
    Arg::new("jq")
        .long("jq")
        .short('q')
        .value_name("EXPR")
        .allow_hyphen_values(true)
        .help("Filter the JSON with a jq expression")
}

pub(crate) fn json_args() -> [Arg; 2] {
    [
        Arg::new("json")
            .long("json")
            .value_name("FIELDS")
            .help("Select fields; bare --json lists valid fields and exits 2")
            .num_args(0..=1)
            .default_missing_value(""),
        jq_arg(),
    ]
}

pub(crate) const LIST_JQ_HELP: &str =
    "--jq filters the list of selected rows without the coverage envelope.";

fn limit_arg() -> Arg {
    Arg::new("limit")
        .short('L')
        .long("limit")
        .value_name("N")
        .value_parser(clap::value_parser!(u64).range(1..=100))
        .help("At most 100; 30 if omitted. A note on stderr tells when there is more")
}

fn repo_arg(required: bool) -> Arg {
    Arg::new("repo")
        .short('R')
        .long("repo")
        .value_name("OWNER/REPO")
        .required(required)
        .help("Repository to act on; there is no working tree to infer one from")
}

/// The single positional number, refused below 1 by the parser rather than by the capability.
fn number_arg(help: &'static str) -> Arg {
    Arg::new("number")
        .value_name("NUMBER")
        .required(true)
        .value_parser(clap::value_parser!(u64).range(1..=crate::MAX_NUMBER as u64))
        .help(help)
}

fn limited_body() -> [Arg; 2] {
    body(format!(
        "Body text, up to {} bytes including piped input",
        crate::MAX_BODY_IN_BYTES
    ))
}

/// `--body TEXT` or `--body-file -`, the one argument whose value may be piped in.
fn body(help: impl Into<clap::builder::StyledStr>) -> [Arg; 2] {
    [
        Arg::new("body")
            .short('b')
            .long("body")
            .value_name("TEXT")
            .help(help),
        Arg::new("body-file")
            .long("body-file")
            .short('F')
            .value_name("-")
            .value_parser(["-"])
            .conflicts_with("body")
            .help("Read the body from the value piped into the word"),
    ]
}

fn match_head_commit() -> Arg {
    Arg::new("match-head-commit")
        .long("match-head-commit")
        .value_name("SHA")
        .help("Refuse unless the pull request's head still matches this SHA")
}

/// One member of a mutually exclusive group, which is how `gh` spells a choice.
fn event_flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .short(match name {
            "approve" => 'a',
            "comment" => 'c',
            "request-changes" | "rebase" => 'r',
            "merge" => 'm',
            "squash" => 's',
            _ => unreachable!(),
        })
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Turns clap's matches into the proposal the selected subcommand names.
///
/// Runs only after clap accepted the argv, so the subcommand and its required arguments are
/// present; what remains is what clap cannot know — whether `owner/repo` is well formed, whether
/// anything was piped, and which capability an event flag selects.
fn dispatch(
    matches: ArgMatches,
    stdin_piped: bool,
) -> Result<(&'static str, Value), ProviderError> {
    let (area, area_matches) = matches
        .subcommand()
        .ok_or_else(|| usage("gh: missing command"))?;
    if area == "api" {
        let (id, mut input) = api_route(area_matches, stdin_piped)?;
        if let Some(expr) = area_matches.get_one::<String>("jq") {
            input["_cliJq"] = json!(expr);
        }
        return Ok((id, input));
    }
    let (verb, matches) = area_matches
        .subcommand()
        .ok_or_else(|| usage(format!("gh {area}: missing subcommand")))?;
    let command = format!("{area} {verb}");
    let mut input = Map::new();

    let capability = match (area, verb) {
        ("run", "cancel" | "delete" | "rerun") | ("workflow", _) | ("cache", _) => {
            insert_repo(&mut input, matches)?;
            crate::actions_cli::dispatch(area, verb, matches, &mut input, stdin_piped)?
        }
        ("run", "list" | "view") => {
            insert_repo(&mut input, matches)?;
            crate::actions::dispatch(verb, matches, &mut input)?;
            if verb == "list" {
                ids::RUN_LIST
            } else if matches.get_flag("log") || matches.get_flag("log-failed") {
                ids::LOGS_READ
            } else {
                ids::RUN_READ
            }
        }
        ("pr", "create") => {
            insert_repo(&mut input, matches)?;
            for key in ["base", "head", "title"] {
                insert_required_text(&mut input, key, matches)?;
            }
            let body = body_text(matches, stdin_piped)?
                .ok_or_else(|| usage("gh pr create: supply --body or --body-file -"))?;
            input.insert("body".into(), Value::String(body));
            mark_piped_body(&mut input, matches);
            input.insert("draft".into(), json!(matches.get_flag("draft")));
            ids::PR_CREATE
        }
        ("pr", "list") => {
            insert_repo(&mut input, matches)?;
            insert_text(&mut input, "state", matches.get_one::<String>("state"));
            if let Some(author) = matches.get_one::<String>("author") {
                crate::validate_login(author).map_err(|_| usage("gh: invalid author login"))?;
                insert_text(&mut input, "author", Some(author));
            }
            ids::PR_LIST
        }
        ("pr", "view") => {
            if matches.get_flag("comments") {
                input.insert("comments".into(), json!(true));
            }
            insert_repo_and_number(&mut input, matches)?;
            if matches
                .get_one::<String>("json")
                .is_some_and(|fields| crate::pr_view::needs_linked(fields))
            {
                ids::PR_LINKED
            } else {
                ids::PR_READ
            }
        }
        ("pr", "diff") => {
            if matches.get_flag("patch") && matches.get_flag("name-only") {
                return Err(usage(
                    "gh pr diff: --patch and --name-only cannot be used together",
                ));
            }
            for (flag, field) in [
                ("patch", "patch"),
                ("name-only", "nameOnly"),
                ("allow-escape-sequences", "allowEscapeSequences"),
            ] {
                if matches.get_flag(flag) {
                    input.insert(field.into(), json!(true));
                }
            }
            if let Some(patterns) = matches.get_many::<String>("exclude") {
                let patterns = patterns.cloned().collect::<Vec<_>>();
                crate::diff::patterns(&patterns)
                    .map_err(|_| usage("gh pr diff --exclude: invalid value"))?;
                input.insert("exclude".into(), json!(patterns));
            }
            insert_repo_and_number(&mut input, matches)?;
            input.insert("_cliOutput".into(), json!(""));
            ids::PR_DIFF
        }
        ("pr", "checks") => {
            if matches.get_flag("required") {
                return Err(usage(
                    "gh: --required is not supported: required-check data is GraphQL-only",
                ));
            }
            insert_repo_and_number(&mut input, matches)?;
            ids::PR_STATUS
        }
        ("pr", "edit") => {
            let (id, names) = match (
                matches.get_many::<String>("add-label"),
                matches.get_many::<String>("remove-label"),
            ) {
                (Some(names), None) => (ids::PR_LABEL_ADD, names),
                (None, Some(names)) => (ids::PR_LABEL_REMOVE, names),
                (Some(_), Some(_)) => {
                    return Err(usage(
                        "gh pr edit: run --add-label first, then run gh pr edit again with --remove-label",
                    ));
                }
                (None, None) => {
                    return Err(usage(
                        "gh pr edit: supply --add-label NAME or --remove-label NAME",
                    ));
                }
            };
            let names = names.cloned().collect::<Vec<_>>();
            crate::labels::validate_names(&names)
                .map_err(|error| usage(format!("gh pr edit: {error}")))?;
            insert_edit_target(&mut input, matches)?;
            input.insert("labels".into(), json!(names));
            id
        }
        ("pr", "review") => {
            insert_repo_and_number(&mut input, matches)?;
            if let Some(sha) = matches.get_one::<String>("match-head-commit") {
                crate::validate_expected_sha(Some(sha))
                    .map_err(|_| usage("gh pr review --match-head-commit: invalid value"))?;
                insert_text(&mut input, "expectedHeadSha", Some(sha));
            }
            // The group is `required`, so exactly one of the three is set.
            if matches.get_flag("approve") {
                insert_text(
                    &mut input,
                    "body",
                    body_text(matches, stdin_piped)?.as_ref(),
                );
                mark_piped_body(&mut input, matches);
                ids::PR_APPROVE
            } else {
                let event = if matches.get_flag("comment") {
                    "--comment"
                } else {
                    "--request-changes"
                };
                let text = body_text(matches, stdin_piped)?
                    .ok_or_else(|| usage(format!("gh: {event} requires --body text")))?;
                input.insert("body".to_owned(), Value::String(text));
                mark_piped_body(&mut input, matches);
                if matches.get_flag("comment") {
                    ids::PR_COMMENT
                } else {
                    ids::PR_REQUEST_CHANGES
                }
            }
        }
        ("pr", "merge") => {
            insert_repo_and_number(&mut input, matches)?;
            insert_text(
                &mut input,
                "body",
                body_text(matches, stdin_piped)?.as_ref(),
            );
            if let Some(body) = input
                .get("body")
                .and_then(Value::as_str)
                .filter(|body| *body != crate::typed::STDIN_BODY)
            {
                if body.is_empty() {
                    return Err(usage("gh pr merge --body: invalid value"));
                }
                crate::validate_body_size(body)?;
            }
            if let Some(subject) = matches.get_one::<String>("subject") {
                crate::validate_message(subject)
                    .map_err(|_| usage("gh pr merge --subject: invalid value"))?;
            }
            mark_piped_body(&mut input, matches);
            insert_text(&mut input, "subject", matches.get_one::<String>("subject"));
            insert_text(
                &mut input,
                "expectedHeadSha",
                matches.get_one::<String>("match-head-commit"),
            );
            for method in ["merge", "squash", "rebase"] {
                if matches.get_flag(method) {
                    input.insert("mergeMethod".to_owned(), Value::String(method.to_owned()));
                }
            }
            ids::PR_MERGE
        }
        ("release", "list") => {
            insert_repo(&mut input, matches)?;
            if let Some(limit) = matches.get_one::<u64>("limit") {
                input.insert("limit".into(), json!(limit));
            }
            ids::RELEASE_LIST
        }
        ("repo", "list") => {
            let owner = required_text(matches, "owner")?;
            crate::validate_login(owner).map_err(|_| usage("gh repo list: invalid owner"))?;
            insert_text(&mut input, "owner", Some(owner));
            crate::qualifiers::repo_dispatch(matches, &mut input)?;
            ids::REPO_LIST
        }
        ("repo", "view") => {
            let slug = required_text(matches, "slug")?;
            let (owner, repo) = parse_repo(slug)?;
            input.insert("owner".to_owned(), Value::String(owner));
            input.insert("repo".to_owned(), Value::String(repo));
            ids::REPO_READ
        }
        ("repo", "create-branch") => {
            insert_repo(&mut input, matches)?;
            insert_required_text(&mut input, "name", matches)?;
            let from = matches
                .get_one::<String>("from")
                .filter(|sha| crate::is_sha(sha))
                .ok_or_else(|| usage(crate::proposals::FROM_HINT))?;
            insert_text(&mut input, "from", Some(from));
            ids::BRANCH_CREATE
        }
        ("repo", "commit") => {
            insert_repo(&mut input, matches)?;
            insert_required_text(&mut input, "branch", matches)?;
            insert_required_text(&mut input, "message", matches)?;
            if !stdin_piped {
                return Err(usage(crate::proposals::FILES_HINT));
            }
            ids::COMMIT_CREATE
        }
        ("repo", "write-file") => {
            insert_repo(&mut input, matches)?;
            let path = insert_required_text(&mut input, "path", matches)?;
            let branch = insert_required_text(&mut input, "branch", matches)?;
            let message = insert_required_text(&mut input, "message", matches)?;
            crate::content_write::validate_target(path, branch, message)
                .map_err(|_| usage("gh repo write-file: invalid path, branch, or message"))?;
            if let Some(sha) = matches.get_one::<String>("sha") {
                crate::validate_expected_sha(Some(sha))
                    .map_err(|_| usage("gh repo write-file: invalid blob SHA"))?;
                input.insert("mode".into(), json!("update"));
                input.insert("sha".into(), json!(sha));
            } else {
                input.insert("mode".into(), json!("create"));
            }
            if !stdin_piped {
                return Err(usage("gh: --body-file -: nothing was piped into the word"));
            }
            input.insert("body".into(), json!(crate::typed::STDIN_BODY));
            mark_piped_body(&mut input, matches);
            ids::CONTENT_WRITE
        }
        ("repo", "read-file" | "read-dir") => {
            insert_repo(&mut input, matches)?;
            let raw = if verb == "read-file" {
                if matches.get_flag("allow-escape-sequences") {
                    input.insert("allowEscapeSequences".into(), json!(true));
                }
                let path = required_text(matches, "path")?;
                if path == "." || path.ends_with('/') {
                    return Err(usage(format!(
                        "gh: {path:?} is a folder. Use gh repo read-dir."
                    )));
                }
                path.as_str()
            } else {
                matches.get_one::<String>("path").map_or("", String::as_str)
            };
            let path = read_path(raw)?;
            input.insert("path".into(), json!(path));
            if let Some(reference) = matches.get_one::<String>("ref") {
                crate::validate_ref(reference).map_err(|_| usage("gh: invalid ref"))?;
                insert_text(&mut input, "ref", Some(reference));
            }
            ids::CONTENT_READ
        }
        ("issue", "view") => {
            if matches.get_flag("comments") {
                input.insert("comments".into(), json!(true));
            }
            insert_repo_and_number(&mut input, matches)?;
            ids::ISSUE_READ
        }
        ("issue", "list") => {
            insert_repo(&mut input, matches)?;
            insert_text(&mut input, "state", matches.get_one::<String>("state"));
            ids::ISSUE_LIST
        }
        ("issue", "comment") => {
            let edit = matches.get_flag("edit-last");
            let delete = matches.get_flag("delete-last");
            let create = matches.get_flag("create-if-none");
            let yes = matches.get_flag("yes");
            if edit && delete {
                return Err(usage(
                    "gh issue comment: --edit-last and --delete-last cannot be used together",
                ));
            }
            if delete && !yes {
                return Err(usage("gh issue comment: --delete-last requires --yes"));
            }
            if create && !edit {
                return Err(usage(
                    "gh issue comment: --create-if-none requires --edit-last",
                ));
            }
            if yes && !delete {
                return Err(usage("gh issue comment: --yes requires --delete-last"));
            }
            for flag in ["body", "body-file"] {
                if delete && matches.contains_id(flag) {
                    return Err(usage(format!(
                        "gh issue comment: --delete-last and --{flag} cannot be used together"
                    )));
                }
            }
            insert_repo_and_number(&mut input, matches)?;
            if !delete {
                let text = body_text(matches, stdin_piped)?
                    .ok_or_else(|| usage(format!("gh: {command} requires --body text")))?;
                input.insert("body".to_owned(), Value::String(text));
                mark_piped_body(&mut input, matches);
            }
            if delete {
                ids::ISSUE_COMMENT_DELETE
            } else if edit && create {
                ids::ISSUE_COMMENT_EDIT_OR_CREATE
            } else if edit {
                ids::ISSUE_COMMENT_EDIT
            } else {
                ids::ISSUE_COMMENT
            }
        }
        ("search", "prs" | "issues" | "repos" | "code" | "commits") => {
            let mut owners = matches.get_many::<String>("owner").unwrap_or_default();
            if owners.len() > 1 {
                return Err(usage(format!(
                    "gh {command}: a search here takes one owner; run it once for each owner"
                )));
            }
            let owner = owners.next();
            let repo = if verb == "repos" {
                None
            } else {
                matches.get_one::<String>("repo")
            };
            let keywords = matches.get_many::<String>("query").unwrap_or_default();
            for keyword in keywords.clone() {
                if keyword.chars().any(char::is_control) {
                    return Err(usage("gh search: query cannot contain control characters"));
                }
                crate::qualifiers::check_keywords(&command, keyword)?;
            }
            if owner.is_some() == repo.is_some() {
                let scope = if verb == "repos" {
                    "--owner"
                } else {
                    "--owner or -R"
                };
                return Err(usage(format!(
                    "gh search: name {scope}; there is no global search here"
                )));
            }
            if let Some(slug) = repo {
                let (owner, repo) = parse_repo(slug)?;
                input.insert("owner".into(), Value::String(owner));
                input.insert("repo".into(), Value::String(repo));
            } else if let Some(owner) = owner {
                crate::validate_login(owner).map_err(|_| usage("gh search: invalid owner"))?;
                input.insert("owner".into(), Value::String(owner.clone()));
            }
            let query = keywords
                .map(|keyword| {
                    if keyword.contains(char::is_whitespace) && !keyword.contains('"') {
                        format!("\"{keyword}\"")
                    } else {
                        keyword.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            input.insert("query".into(), Value::String(query));
            if matches!(verb, "prs" | "issues") {
                insert_text(&mut input, "state", matches.get_one::<String>("state"));
            }
            if matches!(verb, "prs" | "issues" | "commits")
                && let Some(author) = matches.get_one::<String>("author")
            {
                crate::validate_login(author).map_err(|_| usage("gh search: invalid author"))?;
                insert_text(&mut input, "author", Some(author));
            }
            match verb {
                "prs" => ids::SEARCH_PRS,
                "issues" => ids::SEARCH_ISSUES,
                "repos" => ids::SEARCH_REPOS,
                "code" => ids::SEARCH_CODE,
                _ => ids::SEARCH_COMMITS,
            }
        }
        ("auth", "status") => ids::AUTH_STATUS,
        _ => unreachable!("the supported tree has no other command"),
    };

    if area == "search" || command == "pr list" || command == "issue list" {
        crate::qualifiers::dispatch(&command, matches, &mut input)?;
    }
    if area == "search"
        && input["query"] == ""
        && !crate::qualifiers::runs_without_words(&command, &input)
    {
        return Err(usage(if verb == "commits" {
            "gh search commits: add words to find, or --author LOGIN; GitHub refuses a commit search with only an owner or repository"
        } else {
            "gh search code: add words to find; GitHub refuses a code search with only an owner or repository"
        }));
    }
    if matches!(area, "search")
        || matches!(command.as_str(), "pr list" | "issue list" | "repo list")
    {
        input.insert(
            "_cliLimit".to_owned(),
            Value::from(matches.get_one::<u64>("limit").copied().unwrap_or(30)),
        );
    }
    if let Some(fields) = crate::output::fields(area, verb) {
        if let Some(expr) = matches.get_one::<String>("jq") {
            if !matches.contains_id("json") {
                return Err(usage("cannot use `--jq` without specifying `--json`"));
            }
            input.insert("_cliJq".into(), json!(expr));
        }
        if capability == ids::LOGS_READ || (area == "auth" && !matches.contains_id("json")) {
            return Ok((capability, Value::Object(input)));
        }
        let selection = match matches.get_one::<String>("json") {
            Some(value) if value.is_empty() => {
                return Err(usage(format!(
                    "gh {command}: --json requires fields: {fields}"
                )));
            }
            Some(value) => {
                let mut seen = std::collections::HashSet::new();
                for field in value.split(',') {
                    if !fields.split(',').any(|allowed| allowed == field) || !seen.insert(field) {
                        return Err(usage(format!(
                            "gh {command}: invalid --json field selection; valid fields: {fields}"
                        )));
                    }
                }
                if matches!(command.as_str(), "pr view" | "issue view")
                    && matches.get_flag("comments")
                {
                    crate::pulls::validate_comments(value)?;
                }
                value.as_str()
            }
            None => "",
        };
        if capability == ids::PR_LIST {
            crate::list_filters::check_pr_fields(&input, selection)?;
        }
        input.insert("_cliOutput".to_owned(), Value::String(selection.to_owned()));
        if area == "repo" && matches!(verb, "read-file" | "read-dir") {
            input.insert("_cliKind".to_owned(), Value::String(verb.to_owned()));
        }
    }
    Ok((capability, Value::Object(input)))
}

fn read_path(raw: &str) -> Result<&str, ProviderError> {
    use crate::PathError;

    let path = match raw {
        "." => "",
        _ => raw
            .strip_prefix("./")
            .or_else(|| raw.strip_prefix('/'))
            .unwrap_or(raw),
    };
    let path = path
        .strip_suffix('/')
        .filter(|p| !p.is_empty())
        .unwrap_or(path);
    crate::validate_path(path).map_err(|error| {
        usage(match error {
            PathError::TooLong(bytes) => format!(
                "gh: path is {bytes} bytes (limit {} bytes). Shorten {raw:?}.",
                crate::MAX_PATH_BYTES
            ),
            PathError::EmptyPart => format!("gh: remove the empty path component from {raw:?}."),
            PathError::Dot => format!("gh: remove the '.' component from {raw:?}."),
            PathError::Parent => format!("gh: remove the '..' component from {raw:?}."),
            PathError::Control => format!("gh: remove the control character from {raw:?}."),
        })
    })?;
    Ok(path)
}

fn api_route(matches: &ArgMatches, piped: bool) -> Result<(&'static str, Value), ProviderError> {
    let route = required_text(matches, "route")?;
    let route = route.strip_prefix('/').unwrap_or(route);
    if route == "graphql" {
        return Ok((
            ids::GRAPHQL_EXECUTE,
            crate::graphql_api::cli(matches, piped)?,
        ));
    }
    let given =
        |flag: &str| matches.value_source(flag) == Some(clap::parser::ValueSource::CommandLine);
    let (path, query) = route
        .split_once('?')
        .map_or((route, None), |(path, query)| (path, Some(query)));
    let parts: Vec<_> = path.splitn(5, '/').collect();
    let (id, input) = match (parts.as_slice(), query) {
        (["user"], None) => (ids::USER_SELF_READ, serde_json::json!({})),
        (["users", login], None) => {
            crate::validate_login(login).map_err(|_| usage("gh api: invalid login"))?;
            (ids::USER_READ, serde_json::json!({"login": login}))
        }
        (["repos", owner, repo, "branches"], query) => {
            crate::validate_login(owner).map_err(|_| usage("gh api: invalid owner"))?;
            crate::validate_repo(repo).map_err(|_| usage("gh api: invalid repository"))?;
            if given("paginate") {
                let page = |page| crate::repos::branch_list_path(owner, repo, page, Some(100));
                return Err(usage(format!(
                    "gh api --paginate: this route answers one page a call. Run gh api '{}', then gh api '{}' if stderr says there are more",
                    page(None),
                    page(Some(2)),
                )));
            }
            (
                ids::BRANCH_READ,
                branch_list(owner, repo, query.unwrap_or_default())?,
            )
        }
        (["repos", owner, repo, "branches", branch], None) => {
            crate::validate_login(owner).map_err(|_| usage("gh api: invalid owner"))?;
            crate::validate_repo(repo).map_err(|_| usage("gh api: invalid repository"))?;
            crate::validate_ref(branch).map_err(|_| usage("gh api: invalid branch"))?;
            (
                ids::BRANCH_READ,
                serde_json::json!({"owner": owner, "repo": repo, "branch": branch}),
            )
        }
        (["repos", owner, repo, "commits", reference], None) => {
            crate::validate_login(owner).map_err(|_| usage("gh api: invalid owner"))?;
            crate::validate_repo(repo).map_err(|_| usage("gh api: invalid repository"))?;
            crate::validate_ref(reference).map_err(|_| usage("gh api: invalid ref"))?;
            (
                ids::COMMIT_READ,
                serde_json::json!({"owner": owner, "repo": repo, "ref": reference}),
            )
        }
        _ => {
            return Err(usage(format!(
                concat!(
                    "gh api: this provider has no route for {}. It has: ",
                    api_routes!()
                ),
                route
            )));
        }
    };
    for flag in ["raw-field", "field", "input", "paginate", "slurp", "silent"] {
        if given(flag) {
            return Err(usage(format!(
                "gh api --{flag}: not available in this environment (by policy)"
            )));
        }
    }
    Ok((id, input))
}

fn branch_list(owner: &str, repo: &str, query: &str) -> Result<Value, ProviderError> {
    let mut input = Map::from_iter([
        ("owner".to_owned(), Value::from(owner)),
        ("repo".to_owned(), Value::from(repo)),
    ]);
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (field, most) = match key {
            "page" => ("page", u32::MAX),
            "per_page" => ("perPage", crate::MAX_REST_PAGE as u32),
            _ => return Err(branch_list_usage()),
        };
        let value = value
            .parse::<u32>()
            .ok()
            .filter(|value| (1..=most).contains(value))
            .ok_or_else(branch_list_usage)?;
        if input.insert(field.to_owned(), Value::from(value)).is_some() {
            return Err(branch_list_usage());
        }
    }
    Ok(Value::Object(input))
}

fn branch_list_usage() -> ProviderError {
    usage(
        "gh api: repos/O/R/branches takes only ?page= (1 or more) and ?per_page= (1 to 100), each once",
    )
}

/// Every `(area, verb)` `dispatch` answers, paired with the capability it proposes.
///
/// The table exists so a test can walk it against both the command tree and the manifest; nothing
/// at runtime reads it.
#[cfg(test)]
pub(crate) const DISPATCH_TABLE: &[(&str, &str, &str)] = &[
    ("cache", "delete", ids::CACHE_DELETE),
    ("cache", "list", ids::CACHE_LIST),
    ("workflow", "disable", ids::WORKFLOW_DISABLE),
    ("workflow", "enable", ids::WORKFLOW_ENABLE),
    ("workflow", "run", ids::WORKFLOW_RUN),
    ("workflow", "view", ids::WORKFLOW_READ),
    ("workflow", "list", ids::WORKFLOW_LIST),
    ("run", "delete", ids::RUN_DELETE),
    ("run", "rerun", ids::RUN_RERUN),
    ("run", "cancel", ids::RUN_CANCEL),
    ("run", "list", ids::RUN_LIST),
    ("run", "view", ids::RUN_READ),
    ("pr", "list", ids::PR_LIST),
    ("pr", "view", ids::PR_READ),
    ("pr", "diff", ids::PR_DIFF),
    ("pr", "checks", ids::PR_STATUS),
    ("pr", "edit", ids::PR_LABEL_ADD),
    ("pr", "edit", ids::PR_LABEL_REMOVE),
    ("pr", "review", ids::PR_APPROVE),
    ("pr", "review", ids::PR_COMMENT),
    ("pr", "review", ids::PR_REQUEST_CHANGES),
    ("pr", "merge", ids::PR_MERGE),
    ("repo", "view", ids::REPO_READ),
    ("repo", "list", ids::REPO_LIST),
    ("release", "list", ids::RELEASE_LIST),
    ("repo", "read-file", ids::CONTENT_READ),
    ("repo", "create-branch", ids::BRANCH_CREATE),
    ("repo", "commit", ids::COMMIT_CREATE),
    ("pr", "create", ids::PR_CREATE),
    ("repo", "write-file", ids::CONTENT_WRITE),
    ("repo", "read-dir", ids::CONTENT_READ),
    ("issue", "view", ids::ISSUE_READ),
    ("issue", "list", ids::ISSUE_LIST),
    ("issue", "comment", ids::ISSUE_COMMENT),
    ("issue", "comment", ids::ISSUE_COMMENT_EDIT),
    ("issue", "comment", ids::ISSUE_COMMENT_DELETE),
    ("issue", "comment", ids::ISSUE_COMMENT_EDIT_OR_CREATE),
    ("auth", "status", ids::AUTH_STATUS),
    ("search", "prs", ids::SEARCH_PRS),
    ("search", "issues", ids::SEARCH_ISSUES),
    ("search", "repos", ids::SEARCH_REPOS),
    ("search", "code", ids::SEARCH_CODE),
    ("search", "commits", ids::SEARCH_COMMITS),
];

fn insert_edit_target(
    input: &mut Map<String, Value>,
    matches: &ArgMatches,
) -> Result<(), ProviderError> {
    let target = required_text(matches, "pull")?;
    let repo = matches.get_one::<String>("repo");
    let selector = || {
        usage("gh pr edit: use NUMBER -R OWNER/REPO or https://github.com/OWNER/REPO/pull/NUMBER")
    };
    let (slug, number) = match target.strip_prefix("https://github.com/") {
        Some(path) => {
            let (slug, number) = path
                .strip_suffix('/')
                .unwrap_or(path)
                .rsplit_once("/pull/")
                .ok_or_else(selector)?;
            if repo.is_some_and(|given| !given.eq_ignore_ascii_case(slug)) {
                return Err(usage(
                    "gh pr edit: -R conflicts with the pull request URL. Use the URL alone",
                ));
            }
            (slug, number)
        }
        None => (repo.ok_or_else(selector)?.as_str(), target.as_str()),
    };
    let (owner, repo) = parse_repo(slug)?;
    let number = number.parse::<u32>().map_err(|error| {
        usage(format!(
            "gh pr edit: use a numeric pull request ID ({error})"
        ))
    })?;
    if crate::validate_number(number).is_err() {
        return Err(usage(format!(
            "gh pr edit: use a pull request number from 1 to {}",
            crate::MAX_NUMBER
        )));
    }
    input.insert("owner".into(), Value::String(owner));
    input.insert("repo".into(), Value::String(repo));
    input.insert("number".into(), Value::from(number));
    Ok(())
}

fn insert_repo(input: &mut Map<String, Value>, matches: &ArgMatches) -> Result<(), ProviderError> {
    let slug = required_text(matches, "repo")?;
    let (owner, repo) = parse_repo(slug)?;
    input.insert("owner".to_owned(), Value::String(owner));
    input.insert("repo".to_owned(), Value::String(repo));
    Ok(())
}

fn insert_repo_and_number(
    input: &mut Map<String, Value>,
    matches: &ArgMatches,
) -> Result<(), ProviderError> {
    insert_repo(input, matches)?;
    let number = matches
        .get_one::<u64>("number")
        .ok_or_else(|| usage("gh: missing number"))?;
    input.insert("number".to_owned(), Value::from(*number));
    Ok(())
}

fn insert_text(input: &mut Map<String, Value>, key: &str, value: Option<&String>) {
    if let Some(value) = value {
        input.insert(key.to_owned(), Value::String(value.clone()));
    }
}

fn required_text<'a>(matches: &'a ArgMatches, key: &str) -> Result<&'a String, ProviderError> {
    matches
        .get_one::<String>(key)
        .ok_or_else(|| usage(format!("gh: missing {key}")))
}

fn insert_required_text<'a>(
    input: &mut Map<String, Value>,
    key: &str,
    matches: &'a ArgMatches,
) -> Result<&'a str, ProviderError> {
    let value = required_text(matches, key)?;
    insert_text(input, key, Some(value));
    Ok(value)
}

fn mark_piped_body(input: &mut Map<String, Value>, matches: &ArgMatches) {
    if matches.get_one::<String>("body-file").is_some() {
        input.insert(crate::typed::STDIN_BODY_FIELD.to_owned(), Value::Bool(true));
    }
}

/// Resolves `--body TEXT` or `--body-file -` into the text to post.
///
/// Whether anything was piped is exactly what clap cannot know, so `--body-file -` with nothing
/// on stdin is a decline naming its cause rather than an empty comment.
fn body_text(matches: &ArgMatches, stdin_piped: bool) -> Result<Option<String>, ProviderError> {
    if let Some(text) = matches.get_one::<String>("body") {
        return Ok(Some(text.clone()));
    }
    if matches.get_one::<String>("body-file").is_some() {
        if !stdin_piped {
            return Err(usage("gh: --body-file -: nothing was piped into the word"));
        }
        return Ok(Some(crate::typed::STDIN_BODY.to_owned()));
    }
    Ok(None)
}

/// Splits `owner/repo`, structurally only; deeper grammar checks belong to the provider.
fn parse_repo(value: &str) -> Result<(String, String), ProviderError> {
    let mut parts = value.splitn(2, '/');
    let owner = parts.next().unwrap_or_default();
    let repo = parts.next().unwrap_or_default();
    if crate::validate_login(owner).is_err()
        || crate::validate_repo(repo).is_err()
        || repo.contains('/')
    {
        return Err(usage(format!(
            "gh: repository {value:?} must be formatted as owner/repo"
        )));
    }
    Ok((owner.to_owned(), repo.to_owned()))
}

#[cfg(test)]
mod tests {
    use dekopon_provider_sdk::CommandRunOutcome;

    #[test]
    fn secret_override_is_proposed_without_changing_the_capability_input() {
        let outcome = |args: &[&str]| -> CommandRunOutcome {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            serde_json::from_str(&dekopon_provider_sdk::__typed_run_command::<crate::Gh>(
                &args, false,
            ))
            .unwrap()
        };
        let CommandRunOutcome::Proposed {
            capability: a,
            input: x,
            secret_use: None,
        } = outcome(&["repo", "view", "org/repo"])
        else {
            panic!("default proposal")
        };
        let CommandRunOutcome::Proposed {
            capability: b,
            input: y,
            secret_use: Some(secret),
        } = outcome(&[
            "--secret",
            "drn:secret:github/labs",
            "repo",
            "view",
            "org/repo",
        ])
        else {
            panic!("explicit proposal")
        };
        assert_eq!(a, b);
        assert_eq!(x, y);
        assert_eq!(
            secret,
            dekopon_provider_sdk::SecretUseProposal::HttpBearer {
                secret: "drn:secret:github/labs".parse().unwrap()
            }
        );
        assert!(matches!(
            outcome(&["--secret", "invalid", "repo", "view", "org/repo"]),
            CommandRunOutcome::Rendered { status: 2, .. }
        ));
    }

    use dekopon_provider_sdk::provider;
    use serde_json::{Value, json};

    use super::{DISPATCH_TABLE, tree};
    use crate::{Gh, error::ProviderError};

    #[test]
    fn search_requires_one_structural_scope_and_closed_qualifiers() {
        for (words, id) in [
            (
                &[
                    "search", "prs", "fix", "-R", "o/r", "--state", "closed", "--author", "dev",
                ][..],
                "gh.search.prs",
            ),
            (
                &["search", "issues", "fix", "--owner", "o"][..],
                "gh.search.issues",
            ),
            (
                &["search", "repos", "fix", "--owner", "o"][..],
                "gh.search.repos",
            ),
            (
                &["search", "code", "fix", "-R", "o/r"][..],
                "gh.search.code",
            ),
            (
                &["search", "commits", "fix", "-R", "o/r", "--author", "dev"][..],
                "gh.search.commits",
            ),
        ] {
            assert_eq!(dispatch(words).0, id);
        }
        for words in [
            &["search", "prs", "fix"][..],
            &["search", "prs", "fix", "-R", "o/r", "--owner", "o"][..],
            &["search", "prs", "repo:other/r", "-R", "o/r"][..],
            &["search", "code", "fix", "-R", "o/r", "--author", "dev"][..],
            &["search", "repos", "fix", "-R", "o/r"][..],
            &[
                "search", "issues", "fix", "--owner", "o", "--state", "merged",
            ][..],
        ] {
            match run(
                &words.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
                None,
            ) {
                Ok(CommandRun::Rendered { status: 2, .. }) => {}
                Err(error) => assert_eq!(error.code(), "usage"),
                other => panic!("expected refusal: {other:?}"),
            }
        }
    }

    #[test]
    fn repo_list_and_bounded_limits_propose_their_own_grants() {
        for (argv, id) in [
            (
                &["repo", "list", "octo", "-L", "100", "--json", "name"][..],
                "gh.repo.list",
            ),
            (
                &[
                    "pr",
                    "list",
                    "-R",
                    "octo/hello",
                    "--author",
                    "dev",
                    "-L",
                    "100",
                ][..],
                "gh.pull-request.list",
            ),
            (
                &["issue", "list", "-R", "octo/hello", "--limit", "100"][..],
                "gh.issue.list",
            ),
        ] {
            let (actual, input) = dispatch(argv);
            assert_eq!(actual, id);
            assert_eq!(input["_cliLimit"], 100);
        }
        assert_eq!(dispatch(&["repo", "list", "octo"]).1["_cliLimit"], 30);
        for argv in [
            &["repo", "list"][..],
            &["repo", "list", "octo", "-L", "101"][..],
            &["release", "list"],
            &["release", "list", "-R", "o/r", "-L", "0"],
            &["release", "ls", "-R", "o/r", "--limit", "101"],
            &["pr", "list", "-R", "octo/hello", "-L", "0"][..],
        ] {
            let outcome = run(
                &argv.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
                None,
            )
            .expect("usage renders");
            assert!(matches!(outcome, CommandRun::Rendered { status: 2, .. }));
        }
    }

    #[derive(Debug, PartialEq)]
    enum CommandRun {
        Proposal {
            capability: String,
            input: Value,
        },
        Rendered {
            stdout: String,
            stderr: String,
            status: u8,
        },
    }
    impl CommandRun {
        fn proposal(capability: dekopon_provider_sdk::CapabilityId, input: Value) -> Self {
            Self::Proposal {
                capability: capability.to_string(),
                input,
            }
        }
    }
    fn run(argv: &[String], stdin: Option<&str>) -> Result<CommandRun, ProviderError> {
        match serde_json::from_str::<CommandRunOutcome>(
            &dekopon_provider_sdk::__typed_run_command::<crate::Gh>(argv, stdin.is_some()),
        )
        .expect("command outcome JSON")
        {
            CommandRunOutcome::Proposed {
                capability, input, ..
            } => Ok(CommandRun::Proposal {
                capability: capability.to_string(),
                input,
            }),
            CommandRunOutcome::Rendered {
                stdout,
                stderr,
                status,
            } => Ok(CommandRun::Rendered {
                stdout,
                stderr,
                status,
            }),
            CommandRunOutcome::Failed { error } => Err(ProviderError::new("usage", error.message)),
        }
    }

    /// The argv one `gh …` command line reaches the guest as: the word is not part of it.
    fn argv(arguments: &[&str]) -> Vec<String> {
        arguments
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect()
    }

    /// Runs one `gh …` argv, asserting it proposed.
    fn dispatch(arguments: &[&str]) -> (String, Value) {
        match run(&argv(arguments), None).expect("gh proposes") {
            CommandRun::Proposal { capability, input } => (capability, input),
            other => panic!("expected a proposal for {arguments:?}, got {other:?}"),
        }
    }

    /// Runs one `gh …` argv, asserting the guest declined it outright.
    fn refuse(arguments: &[&str]) -> ProviderError {
        run(&argv(arguments), None).expect_err("gh must decline")
    }

    /// Runs one `gh …` argv, asserting clap answered it as a command-line program would.
    fn rendered(arguments: &[&str]) -> (String, String, u8) {
        match run(&argv(arguments), None).expect("rendered, not declined") {
            CommandRun::Rendered {
                stdout,
                stderr,
                status,
            } => (stdout, stderr, status),
            other => panic!("expected rendered text for {arguments:?}, got {other:?}"),
        }
    }

    /// The word is selected before the guest runs, so it is never in `argv`.
    ///
    /// `dekopon-provider-sdk`'s `Provider::run_command` says so outright — "the command word is
    /// selected before this call; `argv` contains only the arguments after it" — and the broker
    /// protocol's `RunCommand` frame carries it in its own field. A parser that dropped the first
    /// element read `view` as the area and failed every `gh <area> <verb>` with a usage error, so
    /// this asserts the wire shape directly rather than only through the helper above.
    #[test]
    fn the_first_argument_is_the_area_not_the_command_word() {
        let (capability, input) = dispatch(&["pr", "view", "7", "-R", "o/r"]);
        assert_eq!(capability, "gh.pull-request.read");
        assert_eq!(
            input,
            json!({"owner": "o", "repo": "r", "number": 7, "_cliOutput": ""})
        );
    }

    /// The manifest is what the broker authorizes against, so a command word that proposes a
    /// capability nobody declared would be an exit code a model discovers mid-session.
    ///
    /// The `ids::*` constants make a renamed capability a build error; this closes the other half,
    /// that `capabilities()` still declares every one of them.
    #[test]
    fn every_dispatch_target_is_declared_in_the_manifest() {
        let declared = provider::manifest::<Gh>()
            .expect("manifest")
            .capabilities
            .iter()
            .map(|capability| capability.id.as_str().to_owned())
            .collect::<Vec<_>>();
        for (area, verb, capability) in DISPATCH_TABLE {
            assert!(
                declared.iter().any(|id| id == capability),
                "gh {area} {verb} proposes {capability}, which the manifest does not declare"
            );
        }
    }

    /// The command tree is what clap parses and what the help pages are rendered from, so it is
    /// asserted directly: every dispatch target must be reachable as a subcommand.
    #[test]
    fn every_dispatch_target_is_a_subcommand_of_the_tree() {
        let tree = tree();
        for (area, verb, capability) in DISPATCH_TABLE {
            let area_command = tree
                .get_subcommands()
                .find(|command| command.get_name() == *area)
                .unwrap_or_else(|| panic!("{area} is dispatched to but not in the tree"));
            assert!(
                area_command
                    .get_subcommands()
                    .any(|command| command.get_name() == *verb),
                "{area} {verb} ({capability}) is dispatched to but not in the tree"
            );
        }
    }

    #[test]
    fn every_subcommand_maps_to_its_capability_and_input() {
        let cases: &[(&[&str], &str, Value)] = &[
            (
                &[
                    "pr", "list", "-R", "o/r", "--state", "open", "--author", "octocat",
                ],
                "gh.pull-request.list",
                json!({"owner": "o", "repo": "r", "state": "open", "author": "octocat", "_cliLimit": 30}),
            ),
            (
                &["pr", "view", "7", "-R", "o/r"],
                "gh.pull-request.read",
                json!({"owner": "o", "repo": "r", "number": 7}),
            ),
            (
                &["pr", "diff", "7", "-R", "o/r"],
                "gh.pull-request.diff",
                json!({"owner": "o", "repo": "r", "number": 7, "_cliOutput": ""}),
            ),
            (
                &["pr", "checks", "7", "-R", "o/r"],
                "gh.pull-request.status",
                json!({"owner": "o", "repo": "r", "number": 7}),
            ),
            (
                &["pr", "edit", "7", "-R", "o/r", "--add-label", "one,two"],
                "gh.pull-request.label-add",
                json!({"owner":"o","repo":"r","number":7,"labels":["one","two"]}),
            ),
            (
                &[
                    "pr",
                    "edit",
                    "https://github.com/o/pull/pull/42",
                    "--remove-label",
                    "one",
                ],
                "gh.pull-request.label-remove",
                json!({"owner":"o","repo":"pull","number":42,"labels":["one"]}),
            ),
            (
                &["pr", "review", "7", "-R", "o/r", "--approve"],
                "gh.pull-request.approve",
                json!({"owner": "o", "repo": "r", "number": 7}),
            ),
            (
                &["pr", "review", "7", "-R", "o/r", "--comment", "-b", "hm"],
                "gh.pull-request.comment",
                json!({"owner": "o", "repo": "r", "number": 7, "body": "hm"}),
            ),
            (
                &[
                    "pr",
                    "review",
                    "7",
                    "-R",
                    "o/r",
                    "--request-changes",
                    "-b",
                    "no",
                ],
                "gh.pull-request.request-changes",
                json!({"owner": "o", "repo": "r", "number": 7, "body": "no"}),
            ),
            (
                &["pr", "merge", "7", "-R", "o/r", "--squash"],
                "gh.pull-request.merge",
                json!({"owner": "o", "repo": "r", "number": 7, "mergeMethod": "squash"}),
            ),
            (
                &["repo", "view", "o/r"],
                "gh.repo.read",
                json!({"owner": "o", "repo": "r"}),
            ),
            (
                &[
                    "repo",
                    "read-file",
                    "src/lib.rs",
                    "-R",
                    "o/r",
                    "--ref",
                    "main",
                ],
                "gh.content.read",
                json!({"owner": "o", "repo": "r", "path": "src/lib.rs", "ref": "main"}),
            ),
            (
                &["repo", "read-dir", "-R", "o/r"],
                "gh.content.read",
                json!({"owner": "o", "repo": "r", "path": ""}),
            ),
            (
                &["issue", "view", "9", "-R", "o/r"],
                "gh.issue.read",
                json!({"owner": "o", "repo": "r", "number": 9}),
            ),
            (
                &["issue", "list", "-R", "o/r"],
                "gh.issue.list",
                json!({"owner": "o", "repo": "r", "_cliLimit": 30}),
            ),
            (
                &["issue", "comment", "9", "-R", "o/r", "-b", "done"],
                "gh.issue.comment",
                json!({"owner": "o", "repo": "r", "number": 9, "body": "done"}),
            ),
            (
                &["api", "repos/o/r/branches"],
                "gh.branch.read",
                json!({"owner": "o", "repo": "r"}),
            ),
            (
                &["api", "/repos/o/r/branches?per_page=100&page=2"],
                "gh.branch.read",
                json!({"owner": "o", "repo": "r", "page": 2, "perPage": 100}),
            ),
            (
                &["api", "repos/o/r/branches/main"],
                "gh.branch.read",
                json!({"owner": "o", "repo": "r", "branch": "main"}),
            ),
            (
                &["api", "repos/o/r/branches/release/1.2"],
                "gh.branch.read",
                json!({"owner": "o", "repo": "r", "branch": "release/1.2"}),
            ),
            (
                &["api", "repos/o/r/commits/abc123"],
                "gh.commit.read",
                json!({"owner": "o", "repo": "r", "ref": "abc123"}),
            ),
            (
                &["api", "users/octocat"],
                "gh.user.read",
                json!({"login": "octocat"}),
            ),
        ];

        for (arguments, capability, input) in cases {
            let (called, sent) = dispatch(arguments);
            assert_eq!(called, *capability, "{arguments:?}");
            let mut expected = input.clone();
            if let Some(fields) = crate::output::fields(arguments[0], arguments[1]) {
                assert!(!fields.is_empty());
                expected["_cliOutput"] = json!("");
                if arguments[0] == "repo" && matches!(arguments[1], "read-file" | "read-dir") {
                    expected["_cliKind"] = json!(arguments[1]);
                }
            }
            assert_eq!(sent, expected, "{arguments:?}");
        }
    }

    #[test]
    fn merged_pr_list_uses_the_read_grant() {
        let (id, input) = dispatch(&["pr", "list", "-R", "octo/hello", "--state", "merged"]);
        assert_eq!(id, "gh.pull-request.list");
        assert_eq!(input["state"], "merged");
    }

    #[test]
    fn checks_json_proposes_selected_fields_without_changing_grant() {
        let (id, input) = dispatch(&[
            "pr",
            "checks",
            "7",
            "-R",
            "octo/hello",
            "--json",
            "name,bucket",
        ]);
        assert_eq!(id, "gh.pull-request.status");
        assert_eq!(
            input,
            json!({"owner":"octo","repo":"hello","number":7,"_cliOutput":"name,bucket"})
        );
    }

    #[test]
    fn help_renders_on_stdout_at_status_zero() {
        for words in [
            &["--help"][..],
            &["pr", "--help"][..],
            &["pr", "view", "-h"][..],
        ] {
            let (stdout, stderr, status) = rendered(words);
            assert_eq!(status, 0, "{words:?}");
            assert!(stderr.is_empty(), "{words:?}: {stderr:?}");
            assert!(
                !stdout.contains('\u{1b}'),
                "{words:?}: plain, never coloured"
            );
        }
        let (stdout, _, _) = rendered(&["--help"]);
        assert!(stdout.contains("Narrow GitHub operations"), "{stdout:?}");
        assert!(stdout.contains("<COMMAND>\n"), "{stdout:?}");
        assert!(stdout.contains("no raw REST passthrough"), "{stdout:?}");
        let (stdout, _, _) = rendered(&["pr", "view", "-h"]);
        assert!(
            stdout.contains("\nUsage: gh pr view [OPTIONS] --repo <OWNER/REPO> <NUMBER>\n"),
            "{stdout:?}"
        );
    }

    #[test]
    fn native_proposal_usage_names_missing_inputs_and_never_ignores_dry_run() {
        let repo = "example-org/example-config";
        let missing = refuse(&["repo", "create-branch", "proposals/theme", "-R", repo]);
        assert!(
            missing
                .message()
                .contains("gh api repos/example-org/example-config/branches/main")
        );
        assert!(missing.message().contains("gh.branch.read"));
        let missing = refuse(&[
            "repo",
            "commit",
            "-R",
            repo,
            "--branch",
            "proposals/theme",
            "--message",
            "theme",
        ]);
        assert!(missing.message().contains("pipe {\"files\""));
        let args = ["pr", "create", "-R", repo, "-t", "theme", "-b", "body"];
        for branch in ["--base", "--head"] {
            let (_, stderr, status) = rendered(&[args.as_slice(), &[branch, "main"]].concat());
            assert_eq!(status, 2);
            assert!(stderr.contains("name --base and --head because there is no local checkout"));
        }
        let full = [args.as_slice(), &["-B", "main", "-H", "proposals/theme"]].concat();
        assert!(
            refuse(&[full.as_slice(), &["--dry-run"]].concat())
                .message()
                .contains("--dry-run")
        );
        assert_eq!(rendered(&[full.as_slice(), &["-F", "-"]].concat()).2, 2);
    }

    #[test]
    fn a_version_renders_on_stdout_at_status_zero() {
        let (stdout, _, status) = rendered(&["--version"]);
        assert_eq!(status, 0);
        assert_eq!(stdout, format!("gh {}\n", env!("CARGO_PKG_VERSION")));
    }

    /// A bare `gh`, an unknown subcommand, and a missing argument are all usage errors on stderr
    /// at status 2 — the shape a command-line program has, so `$(gh bogus)` captures nothing.
    #[test]
    fn malformed_argv_is_a_usage_error_on_stderr_at_status_two() {
        for words in [
            &[][..],
            &["bogus"][..],
            &["pr"][..],
            &["pr", "create", "-R", "o/r"][..],
            &["--", "pr", "view", "7", "-R", "octo/hello"][..],
            &["pr", "view"][..],
            &["pr", "view", "7"][..],
            &["pr", "view", "seven", "-R", "o/r"][..],
            &["pr", "view", "0", "-R", "o/r"][..],
            &["repo", "view"][..],
            &["pr", "review", "7", "-R", "o/r"][..],
            &["pr", "diff", "7", "-R", "o/r", "--approve"][..],
        ] {
            let (stdout, stderr, status) = rendered(words);
            assert_eq!(status, 2, "{words:?}");
            assert!(stdout.is_empty(), "{words:?}: {stdout:?}");
            assert!(!stderr.is_empty(), "{words:?}");
            assert!(
                !stderr.contains('\u{1b}'),
                "{words:?}: plain, never coloured"
            );
        }
        let (_, stderr, _) = rendered(&["pr", "create", "-R", "o/r"]);
        assert!(
            stderr.contains("name --base and --head because there is no local checkout"),
            "{stderr:?}"
        );
        let (_, stderr, _) = rendered(&["pr", "view", "7"]);
        assert!(stderr.contains("--repo <OWNER/REPO>"), "{stderr:?}");
        let (_, stderr, _) = rendered(&["pr", "diff", "7", "-R", "o/r", "--approve"]);
        assert!(
            stderr.starts_with("error: unexpected argument '--approve'"),
            "{stderr:?}"
        );
        let (_, stderr, _) = rendered(&["--", "pr", "view", "7", "-R", "octo/hello"]);
        assert!(
            stderr.starts_with("error: unexpected argument 'pr'"),
            "{stderr:?}"
        );
    }

    #[test]
    fn proposed_homelab_prompt_lines_parse_with_only_placeholders_replaced() {
        let lines = [
            ("gh pr view N -R owner/repo", "gh.pull-request.read"),
            ("gh pr diff N -R owner/repo", "gh.pull-request.diff"),
            (
                "gh pr view N -R owner/repo --json files",
                "gh.pull-request.read",
            ),
            (
                "gh repo read-file PATH -R owner/repo --ref SHA",
                "gh.content.read",
            ),
            (
                "gh pr review N -R owner/repo --approve",
                "gh.pull-request.approve",
            ),
            (
                "gh pr view N -R owner/repo --json headRefOid",
                "gh.pull-request.read",
            ),
            ("gh api users/LOGIN", "gh.user.read"),
        ];
        assert_eq!(lines.len(), 7);
        for (literal, expected) in lines {
            let concrete = literal
                .replace("users/LOGIN", "users/octo")
                .replace(" PATH ", " README.md ")
                .replace(" SHA", " main")
                .replace(" N ", " 7 ");
            let words = concrete
                .strip_prefix("gh ")
                .expect("literal gh line")
                .split_whitespace()
                .collect::<Vec<_>>();
            let (id, _) = dispatch(&words);
            assert_eq!(id, expected, "{literal}");
        }
        let help = "gh <area> <verb> --help";
        let concrete = help.replace("<area>", "pr").replace("<verb>", "view");
        let words = concrete
            .strip_prefix("gh ")
            .expect("literal help line")
            .split_whitespace()
            .collect::<Vec<_>>();
        let (stdout, stderr, status) = rendered(&words);
        assert_eq!(status, 0, "{help}: {stderr}");
        assert!(stdout.contains("Usage: gh pr view"));
    }

    #[test]
    fn every_gh_line_a_cut_diff_notice_names_parses_to_the_read_it_names() {
        let sha = "a".repeat(40);
        let mut calls = 0;
        let notice = crate::pulls::diff(
            json!({"owner":"octo","repo":"hello","number":7}),
            &crate::GITHUB_API,
            &mut |request| {
                calls += 1;
                if calls > 1 {
                    return crate::testutil::guide_answer(&request, &sha, &[]);
                }
                assert_eq!(
                    request.uri,
                    "https://api.github.com/repos/octo/hello/pulls/7"
                );
                assert!(
                    !request
                        .headers
                        .iter()
                        .any(|header| header.name.eq_ignore_ascii_case("authorization"))
                );
                Ok(crate::Response {
                    status: 200,
                    headers: Vec::new(),
                    body: format!("diff --git a/x b/x\n{}", "+x\n".repeat(70_000)).into_bytes(),
                })
            },
        )
        .expect("cut diff")["notice"]
            .as_str()
            .expect("notice")
            .to_owned();
        assert_eq!(calls, 3);
        for (template, concrete, expected) in [
            (
                crate::pulls::view_command(7, "octo", "hello"),
                crate::pulls::view_command(7, "octo", "hello"),
                crate::ids::PR_READ,
            ),
            (
                crate::pulls::read_command("PATH", "octo", "hello", "SHA"),
                crate::pulls::read_command("src/a.rs", "octo", "hello", &sha),
                crate::ids::CONTENT_READ,
            ),
        ] {
            assert!(notice.contains(&template), "{notice}");
            let words = concrete
                .strip_prefix("gh ")
                .expect("gh line")
                .split_whitespace()
                .collect::<Vec<_>>();
            let (id, input) = dispatch(&words);
            assert_eq!(id, expected, "{concrete}");
            assert_eq!(input["owner"], "octo");
            assert_eq!(input["repo"], "hello");
        }
    }

    #[test]
    fn merge_refuses_queue_as_it_refuses_auto_and_lists_it_as_not_built() {
        let sha = "a".repeat(40);
        let refusal = |flag: &str| {
            let (stdout, stderr, status) = rendered(&[
                "pr",
                "merge",
                "7",
                "-R",
                "o/r",
                flag,
                "--match-head-commit",
                &sha,
            ]);
            assert_eq!(status, 2, "{flag}");
            assert!(stdout.is_empty(), "{flag}");
            assert!(
                stderr.contains(&format!("unexpected argument '{flag}' found")),
                "{stderr}"
            );
            assert!(
                stderr.contains(&format!("gh pr merge {flag} (not built)")),
                "{stderr}"
            );
            stderr
                .replace(&format!("'{flag}'"), "FLAG")
                .replace(&format!("-- {flag}'"), "FLAG")
        };
        assert_eq!(refusal("--queue"), refusal("--auto"));
    }

    #[test]
    fn merge_requires_exactly_one_method_before_proposal() {
        for words in [
            &["pr", "merge", "7", "-R", "o/r"][..],
            &["pr", "merge", "7", "-R", "o/r", "--merge", "--squash"],
        ] {
            let (stdout, _, status) = rendered(words);
            assert_eq!(status, 2, "{words:?}");
            assert!(stdout.is_empty());
        }
        let (id, input) = dispatch(&["pr", "merge", "7", "-R", "o/r", "--rebase"]);
        assert_eq!(id, "gh.pull-request.merge");
        assert_eq!(input["mergeMethod"], "rebase");
    }

    #[test]
    fn review_requires_exactly_one_event() {
        let (_, stderr, status) = rendered(&["pr", "review", "7", "-R", "o/r"]);
        assert_eq!(status, 2);
        assert!(stderr.contains("--approve"), "{stderr:?}");
        let (_, stderr, status) =
            rendered(&["pr", "review", "7", "-R", "o/r", "--approve", "--comment"]);
        assert_eq!(status, 2);
        assert!(stderr.contains("cannot be used with"), "{stderr:?}");
    }

    #[test]
    fn comment_and_request_changes_require_a_body() {
        for event in ["--comment", "--request-changes"] {
            let message = refuse(&["pr", "review", "7", "-R", "o/r", event])
                .message()
                .to_owned();
            assert!(message.contains("--body"), "{message}");
        }
        let message = refuse(&["issue", "comment", "9", "-R", "o/r"])
            .message()
            .to_owned();
        assert!(message.contains("--body"), "{message}");
    }

    /// `--body-file -` is the one argument whose value is piped in, and nothing piped is a decline
    /// naming its cause rather than an empty comment.
    #[test]
    fn a_body_file_dash_reads_the_piped_value() {
        let comment = run(
            &argv(&["issue", "comment", "9", "-R", "o/r", "--body-file", "-"]),
            Some("piped body"),
        )
        .expect("a piped body proposes");
        assert_eq!(
            comment,
            CommandRun::proposal(
                "gh.issue.comment".parse().expect("static capability"),
                json!({"owner": "o", "repo": "r", "number": 9, "body": crate::typed::STDIN_BODY, "_stdinBody": true})
            )
        );

        let review = run(
            &argv(&[
                "pr",
                "review",
                "7",
                "-R",
                "o/r",
                "--request-changes",
                "--body-file",
                "-",
            ]),
            Some("needs work"),
        )
        .expect("a piped body proposes");
        assert_eq!(
            review,
            CommandRun::proposal(
                "gh.pull-request.request-changes"
                    .parse()
                    .expect("static capability"),
                json!({"owner": "o", "repo": "r", "number": 7, "body": crate::typed::STDIN_BODY, "_stdinBody": true})
            )
        );

        let error = refuse(&["issue", "comment", "9", "-R", "o/r", "--body-file", "-"]);
        assert_eq!(error.code(), "usage");
        assert!(error.message().contains("nothing was piped"), "{error:?}");
    }

    /// A path argument is the one place `--body-file` could have pretended to read a file.
    #[test]
    fn a_body_file_path_is_refused_because_there_is_no_filesystem() {
        let (_, stderr, status) = rendered(&[
            "issue",
            "comment",
            "9",
            "-R",
            "o/r",
            "--body-file",
            "body.md",
        ]);
        assert_eq!(status, 2);
        assert!(stderr.contains("body.md"), "{stderr:?}");
    }

    #[test]
    fn native_jq_requires_json_output_and_conflicts_with_silent_and_slurp() {
        for args in [
            &["auth", "status", "-q", "."][..],
            &["run", "list", "-R", "o/r", "--jq", "."],
            &["release", "list", "-R", "o/r", "--jq", "."],
            &["pr", "view", "7", "-R", "o/r", "--jq", ".title"],
        ] {
            let error = refuse(args);
            assert_eq!(error.code(), "usage");
            assert_eq!(
                error.message(),
                "cannot use `--jq` without specifying `--json`"
            );
        }
        for flag in ["--silent", "--slurp"] {
            let (_, stderr, status) = rendered(&[
                "api",
                "graphql",
                "-f",
                "query={viewer{login}}",
                "--jq",
                ".",
                flag,
            ]);
            assert_eq!(status, 2);
            assert!(
                stderr.contains("--jq")
                    && stderr.contains(flag)
                    && stderr.contains("cannot be used"),
                "{stderr}"
            );
        }
        let (_, stderr, status) = rendered(&["workflow", "run", "--json", "--jq", "."]);
        assert_eq!(status, 2);
        assert!(stderr.contains("unexpected argument '--jq'"), "{stderr}");
        let (_, stderr, status) = rendered(&["pr", "view", "7", "--json", "title", "-q", ".title"]);
        assert_eq!(status, 2);
        assert!(stderr.contains("--repo <OWNER/REPO>"), "{stderr}");
    }

    #[test]
    fn lying_flags_are_rejected_with_guidance() {
        for flag in ["--web", "--template"] {
            let mut words = vec!["pr", "view", "7", "-R", "o/r", flag];
            if flag != "--web" {
                words.push(".");
            }
            let failure = refuse(&words);
            assert_eq!(failure.code(), "usage");
            let message = failure.message().to_owned();
            assert!(
                message.contains(&format!(
                    "gh pr view {flag}: not available in this environment"
                )),
                "{flag}: {message}"
            );
        }
        let (id, input) = dispatch(&["pr", "view", "7", "-R", "o/r", "--json=number,title"]);
        assert_eq!(id, "gh.pull-request.read");
        assert_eq!(input["_cliOutput"], "number,title");
    }

    #[test]
    fn native_json_field_selection_is_closed_before_proposal() {
        for (area, verb, args, listed) in [
            ("pr", "view", vec!["7", "-R", "o/r"], "headRefOid"),
            ("pr", "checks", vec!["7", "-R", "o/r"], "bucket"),
            ("issue", "list", vec!["-R", "o/r"], "assignees"),
            ("repo", "view", vec!["o/r"], "defaultBranchRef"),
            ("release", "list", vec!["-R", "o/r"], "publishedAt"),
            (
                "repo",
                "read-file",
                vec!["README.md", "-R", "o/r"],
                "gitSHA",
            ),
        ] {
            let mut words = vec![area, verb];
            words.extend(&args);
            words.push("--json");
            let error = refuse(&words);
            assert_eq!(error.code(), "usage");
            assert!(error.message().contains(listed), "{error:?}");
            let fields = crate::output::fields(area, verb).unwrap();
            assert_eq!(
                error.message(),
                format!("gh {area} {verb}: --json requires fields: {fields}")
            );
            let first = fields.split(',').next().unwrap();
            for selection in [
                String::new(),
                format!("{first},{first}"),
                "unknown".to_owned(),
                format!("{first},"),
                "conclusion".to_owned(),
            ] {
                let mut words = vec![area, verb];
                words.extend(&args);
                words.push("--json");
                words.push(&selection);
                let outcome =
                    dekopon_provider_sdk::provider::command::<crate::Gh>(&argv(&words), false);
                let dekopon_provider_sdk::CommandRunOutcome::Failed { error } = outcome else {
                    panic!("invalid selection must fail before proposal: {words:?}");
                };
                assert_eq!(error.code, "usage");
                let reason = if selection.is_empty() {
                    "--json requires fields"
                } else {
                    "invalid --json field selection; valid fields"
                };
                assert_eq!(
                    error.message,
                    format!("gh {area} {verb}: {reason}: {fields}")
                );
                assert_eq!(
                    dekopon_provider_sdk::provider::Code::USAGE.status().get(),
                    2
                );
            }
        }
        let (id, input) = dispatch(&["repo", "view", "o/r", "--json", "owner,url"]);
        assert_eq!(id, "gh.repo.read");
        assert_eq!(input["_cliOutput"], "owner,url");
    }

    #[test]
    fn native_view_only_fields_are_closed_before_proposal() {
        for words in [
            &["pr", "list", "-R", "o/r", "--json", "files"][..],
            &["pr", "view", "7", "-R", "o/r", "--json", "files,unknown"],
            &[
                "issue",
                "view",
                "9",
                "-R",
                "o/r",
                "--json",
                "comments,comments",
            ],
        ] {
            let outcome = dekopon_provider_sdk::provider::command::<crate::Gh>(&argv(words), false);
            assert!(
                matches!(outcome, dekopon_provider_sdk::CommandRunOutcome::Failed { error } if error.code == "usage"),
                "{words:?}"
            );
        }
        let (id, input) = dispatch(&[
            "pr",
            "view",
            "7",
            "-R",
            "o/r",
            "--json",
            "files,latestReviews",
        ]);
        assert_eq!(id, "gh.pull-request.read");
        assert_eq!(input["_cliOutput"], "files,latestReviews");
    }

    #[test]
    fn search_keywords_with_spaces_are_sent_as_one_quoted_term() {
        assert_eq!(
            dispatch(&["search", "code", "fn parse_config", "-R", "o/r"]).1["query"],
            "\"fn parse_config\""
        );
        assert_eq!(
            dispatch(&["search", "code", "fn", "parse_config", "-R", "o/r"]).1["query"],
            "fn parse_config"
        );
        assert_eq!(
            dispatch(&["search", "issues", "\"exact\"", "-R", "o/r"]).1["query"],
            "\"exact\""
        );
        for (words, expected) in [
            (
                "x repo:other/r",
                "repo: isn't allowed in the query; use -R OWNER/REPO or --owner",
            ),
            (
                "a OR b",
                r#"the word "or" isn't allowed in the query: GitHub reads it as an operator that could widen the search. Search for each side by itself"#,
            ),
        ] {
            assert_eq!(
                refuse(&["search", "code", words, "-R", "o/r"]).message(),
                expected
            );
        }
    }

    #[test]
    fn api_routes_accept_the_leading_slash_upstream_strips() {
        assert_eq!(
            dispatch(&["api", "/repos/o/r/commits/abc"]),
            (
                "gh.commit.read".to_owned(),
                json!({"owner": "o", "repo": "r", "ref": "abc"})
            )
        );
        assert_eq!(dispatch(&["api", "/user"]).0, "gh.user-self.read");
        assert_eq!(refuse(&["api", "//user"]).code(), "usage");
    }

    #[test]
    fn api_accepts_only_finite_routes_without_flags_or_queries() {
        let (id, input) = dispatch(&["api", "user"]);
        assert_eq!(id, "gh.user-self.read");
        assert_eq!(input, json!({}));
        for route in [
            "repos/o/r/pulls",
            "repos/o/r/releases",
            "graphql",
            "user?x=1",
            "users/a?x=1",
            "users/a/b",
        ] {
            assert_eq!(refuse(&["api", route]).code(), "usage");
        }
        for words in [
            &["api", "users/a", "-X", "GET"][..],
            &["api", "users/a", "-f", "x=y"],
            &["api", "users/a", "--method", "POST"],
        ] {
            assert_eq!(
                refuse(words).message(),
                format!(
                    "gh api --{}: not available in this environment (by policy)",
                    if words[2] == "-f" {
                        "raw-field"
                    } else {
                        "method"
                    }
                )
            );
        }
    }

    #[test]
    fn removed_words_and_unproved_flags_refuse_before_proposing() {
        let required = refuse(&["pr", "checks", "7", "-R", "o/r", "--required"]);
        assert!(required.message().contains("GraphQL-only"));
        assert_eq!(refuse(&["pr", "view", "7", "-R", "o?/r"]).code(), "usage");
        for words in [
            &["pr", "files", "7", "-R", "o/r"][..],
            &["pr", "reviews", "7", "-R", "o/r"],
            &["issue", "comments", "7", "-R", "o/r"],
            &["content", "view", "x", "-R", "o/r"],
            &["user", "view", "alice"],
            &["branch", "view", "main", "-R", "o/r"],
            &["commit", "view", "main", "-R", "o/r"],
            &["pr", "list", "-R", "o/r", "--page", "2"],
            &["issue", "list", "-R", "o/r", "--per-page", "5"],
            &["pr", "files", "7", "-R", "o/r", "--no-patch"],
            &[
                "pr",
                "review",
                "7",
                "-R",
                "o/r",
                "--approve",
                "--expected-head-sha",
                "abc",
            ],
            &["repo", "view", "-R", "o/r"],
        ] {
            let (stdout, _, status) = rendered(words);
            assert_eq!(status, 2, "{words:?}");
            assert!(stdout.is_empty(), "{words:?}");
        }
    }

    #[test]
    fn malformed_repositories_are_declined_naming_the_form() {
        let failure = refuse(&["pr", "view", "7", "-R", "just-a-name"]);
        assert_eq!(failure.code(), "usage");
        assert!(failure.message().contains("owner/repo"), "{failure:?}");
    }

    /// Whether a capability is *granted* is not this component's question.
    ///
    /// The rewrite names a capability; the broker decides whether the caller may reach it. That
    /// split is what keeps this a pure function — it holds no session state and could not consult
    /// a grant if it wanted to. `dekopon-shell` reports the ungranted case by name, and
    /// `dekopon-broker` denies the invocation; both are tested there.
    #[test]
    fn rewriting_names_a_capability_without_asserting_any_authority() {
        let (capability, _) = dispatch(&["pr", "review", "7", "-R", "o/r", "--approve"]);
        assert_eq!(capability, "gh.pull-request.approve");
    }
    #[test]
    fn native_repository_searches_need_only_an_owner() {
        let (_, input) = dispatch(&["search", "repos", "--owner", "o"]);
        assert_eq!(
            input,
            json!({"owner": "o", "query": "", "_cliLimit": 30, "_cliOutput": ""})
        );
        let (_, input) = dispatch(&["search", "repos", "--owner", "o", "--stars", ">=1"]);
        assert_eq!(input["query"], "");
        assert_eq!(input["stars"], ">=1");
    }
}
