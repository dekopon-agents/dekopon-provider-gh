#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};

use dekopon_broker_host::{BrokerHostLimits, BrokerProviderRegistry};
use dekopon_gh_provider::Gh;
use dekopon_provider_sdk::{CommandRunOutcome, provider};

#[expect(
    dead_code,
    reason = "Tests consume the production refusal registry data."
)]
#[path = "../src/unavailable.rs"]
mod unavailable;

struct NoHttp;

impl provider::Port for NoHttp {
    fn now_unix_millis(&mut self) -> u64 {
        panic!("help read the clock")
    }
    fn now_nanos(&mut self) -> u64 {
        panic!("help read the clock")
    }
    fn fill_random(&mut self, _: &mut [u8]) {
        panic!("help requested entropy")
    }
    fn settings(&mut self) -> Option<String> {
        panic!("help read settings")
    }
    fn send(&mut self, _: provider::Request) -> Result<provider::Response, provider::HttpError> {
        panic!("help sent HTTP")
    }
    fn stream(
        &mut self,
        _: provider::StreamedRequest<'_>,
    ) -> Result<provider::StreamedResponse, provider::HttpError> {
        panic!("help streamed HTTP")
    }
}

fn registry(runtime: &tokio::runtime::Runtime) -> BrokerProviderRegistry {
    let component = std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name the freshly built component");
    runtime
        .block_on(BrokerProviderRegistry::load(
            [std::path::PathBuf::from(component)],
            BrokerHostLimits::default(),
        ))
        .expect("load real component")
}

fn page(
    runtime: &tokio::runtime::Runtime,
    registry: &BrokerProviderRegistry,
    argv: &[&str],
) -> String {
    let argv: Vec<_> = argv.iter().map(|word| (*word).to_owned()).collect();
    let native = provider::with_port(NoHttp, || {
        dekopon_provider_sdk::__typed_run_command::<Gh>(&argv, false)
    });
    let CommandRunOutcome::Rendered {
        stdout,
        stderr,
        status,
    } = runtime
        .block_on(registry.run_command("gh", &argv, false))
        .expect("import-free help")
    else {
        panic!("help proposed or failed: {argv:?}")
    };
    assert_eq!(status, 0, "{argv:?}: {stderr}");
    assert!(stderr.is_empty(), "{argv:?}: {stderr}");
    let CommandRunOutcome::Rendered {
        stdout: native_stdout,
        stderr: native_stderr,
        status: native_status,
    } = serde_json::from_str(&native).expect("native outcome")
    else {
        panic!("native help proposed or failed: {argv:?}")
    };
    assert_eq!(
        (native_stdout, native_stderr, native_status),
        (stdout.clone(), stderr, status)
    );
    assert!(!stdout.contains("[--help truncated"), "{argv:?}");
    stdout
}

#[test]
fn the_real_component_root_is_complete_below_the_core_help_limit() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let root = page(&runtime, &registry, &["--help"]);
    eprintln!(
        "root help: {} bytes; target <= 1800; hard limit < 2048",
        root.len()
    );
    assert!(root.len() < 2048, "root help: {} bytes", root.len());
    for group in [
        "api",
        "auth",
        "pr",
        "repo",
        "release",
        "issue",
        "search",
        "version",
        "licenses",
        "actions",
        "accessibility",
    ] {
        assert!(
            root.lines()
                .any(|line| line.trim_start().starts_with(&format!("{group} "))),
            "missing {group}: {root}"
        );
    }
    assert!(root.contains("no raw REST passthrough"));
    assert!(root.contains("Use @tsv or @csv for rows."));
    assert!(
        root.contains("env, now, $ENV, input, inputs, IN, INDEX and tostream are unavailable.")
    );
    for route in [
        "user",
        "users/LOGIN",
        "repos/OWNER/REPO/branches,",
        "repos/OWNER/REPO/branches/BRANCH",
        "repos/OWNER/REPO/commits/REF",
    ] {
        assert!(root.contains(route));
    }
    assert!(!root.contains("gh pr view --web"));
}

const GROUPS: [&str; 9] = [
    "auth", "cache", "issue", "pr", "release", "repo", "run", "search", "workflow",
];

#[test]
fn release_help_shows_how_to_measure_gaps_from_one_page_of_publication_times() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let example = "gh release list -R example/widget -L 11 --json tagName,publishedAt";
    let root = page(&runtime, &registry, &["--help"]);
    let group = page(&runtime, &registry, &["release", "--help"]);
    let list = page(&runtime, &registry, &["release", "list", "--help"]);
    assert!(root.contains(example));
    assert!(group.contains("list"));
    assert_eq!(
        list,
        page(&runtime, &registry, &["help", "release", "list"])
    );
    for phrase in [
        example,
        "one GET",
        "alias: ls",
        "GitHub's order",
        "eleven published releases",
        "null publishedAt",
        "tagName,publishedAt,isDraft,isPrerelease",
    ] {
        assert!(list.contains(phrase), "{list}");
    }
}

#[test]
fn each_group_page_describes_its_commands_and_ends_with_one_line_of_absent_names() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let mut absent: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for entry in unavailable::entries().expect("valid refusal registry") {
        if !matches!(
            entry.kind,
            unavailable::Kind::Absent | unavailable::Kind::Command
        ) {
            continue;
        }
        let mut words = entry.command.split_whitespace();
        let group = words.next().unwrap();
        match words.next() {
            Some(verb) if GROUPS.contains(&group) => absent.entry(group).or_default().insert(verb),
            _ => absent.entry("").or_default().insert(group),
        };
    }
    for group in std::iter::once("").chain(GROUPS) {
        let argv: Vec<_> = group.split_whitespace().chain(["--help"]).collect();
        let help = page(&runtime, &registry, &argv);
        eprintln!("gh {}: {} bytes", argv.join(" "), help.len());
        if !group.is_empty() {
            assert_eq!(help, page(&runtime, &registry, &["help", group]));
            assert_eq!(help, page(&runtime, &registry, &[group, "help"]));
        }
        let commands = help.split_once("Commands:\n").unwrap().1;
        for line in commands.lines().take_while(|line| !line.is_empty()) {
            assert!(
                line.split_whitespace().count() > 1,
                "no description on {group}: {line}"
            );
        }
        assert!(
            !help.contains("not available in this environment"),
            "{help}"
        );
        assert!(
            !help.contains("Not available in this environment"),
            "{help}"
        );
        let named = help
            .trim_end()
            .rsplit('\n')
            .next()
            .unwrap()
            .strip_prefix("Not available here: ")
            .map(|names| names.trim_end_matches('.').split(", ").collect());
        assert_eq!(named, absent.remove(group), "{help}");
    }
    assert!(absent.is_empty(), "{absent:?}");
    let repo = page(&runtime, &registry, &["repo", "--help"]);
    for line in [
        "  read-file      Print one file at a branch, tag or commit; no clone needed",
        "  read-dir       List one directory at a branch, tag or commit; no clone needed",
    ] {
        assert!(repo.lines().any(|candidate| candidate == line), "{repo}");
    }
    assert!(repo.len() < 2196, "repo help: {} bytes", repo.len());
}

#[test]
fn every_refused_flag_of_a_working_command_is_on_its_own_page_with_the_reason() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for entry in unavailable::entries().expect("valid refusal registry") {
        let mut subjects = vec![];
        match entry.kind {
            unavailable::Kind::Absent | unavailable::Kind::Command | unavailable::Kind::Syntax => {
                continue;
            }
            unavailable::Kind::Flag | unavailable::Kind::Unlisted => {
                for flag in &entry.flags {
                    let short = flag
                        .short
                        .map_or(String::new(), |short| format!("/-{short}"));
                    subjects.push(format!("gh {} --{}{short}", entry.command, flag.name));
                }
            }
            unavailable::Kind::UnscopedSearch => {
                let scope = if entry.command == "search repos" {
                    "--owner"
                } else {
                    "--owner or -R"
                };
                subjects.push(format!("gh {} without {scope}", entry.command))
            }
        }
        let argv: Vec<_> = entry.command.split_whitespace().chain(["--help"]).collect();
        let help = page(&runtime, &registry, &argv);
        for subject in subjects {
            let line = format!("{subject} ({})", entry.reason);
            assert!(
                help.lines().any(|candidate| candidate.trim() == line),
                "missing {line} on its page"
            );
        }
    }
    let repos = page(&runtime, &registry, &["search", "repos", "--help"]);
    assert!(!repos.contains("-R"), "{repos}");
    for verb in ["view", "checks"] {
        let leaf = page(&runtime, &registry, &["pr", verb, "--help"]);
        assert!(leaf.contains("bare --json lists valid fields and exits 2"));
    }
}

fn refused(
    runtime: &tokio::runtime::Runtime,
    registry: &BrokerProviderRegistry,
    argv: &[&str],
) -> String {
    let argv: Vec<_> = argv.iter().map(|word| (*word).to_owned()).collect();
    match runtime
        .block_on(registry.run_command("gh", &argv, false))
        .expect("import-free refusal")
    {
        CommandRunOutcome::Failed { error } => {
            assert_eq!(error.code, "usage", "{argv:?}");
            assert_eq!(provider::Code::USAGE.status().get(), 2);
            error.message
        }
        other => panic!("{argv:?} must refuse: {other:?}"),
    }
}

#[test]
fn invalid_repo_reads_name_the_path_and_the_rule_before_proposing_a_request() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let message = |verb, path| refused(&runtime, &registry, &["repo", verb, path, "-R", "o/r"]);
    for (path, reason) in [
        ("../x", "the '..' component"),
        ("a/../b", "the '..' component"),
        ("a//b", "the empty path component"),
        ("//src", "the empty path component"),
        ("././src", "the '.' component"),
        ("a\nb", "the control character"),
    ] {
        for verb in ["read-dir", "read-file"] {
            assert_eq!(
                message(verb, path),
                format!("gh: remove {reason} from {path:?}.")
            );
        }
    }
    for path in ["src//", "//", ".//"] {
        assert_eq!(
            message("read-dir", path),
            format!("gh: remove the empty path component from {path:?}.")
        );
    }
    for path in [".", "./", "/", "src/", "./src/"] {
        assert_eq!(
            message("read-file", path),
            format!("gh: {path:?} is a folder. Use gh repo read-dir.")
        );
    }
    let long = format!("./{}x/", "é".repeat(512));
    assert_eq!(
        message("read-dir", &long),
        format!("gh: path is 1025 bytes (limit 1024 bytes). Shorten {long:?}.")
    );
}

#[test]
fn issue_create_explains_piping_and_refuses_bad_arguments_before_proposal() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let group = page(&runtime, &registry, &["issue", "--help"]);
    assert!(
        group
            .lines()
            .any(|line| line.trim_start().starts_with("create ")),
        "{group}"
    );
    let help = page(&runtime, &registry, &["issue", "create", "--help"]);
    let pipe = "fs cat body.md | gh issue create -R octo/hello -t T -F -";
    for phrase in [pipe, "one POST", "4096 bytes", "--assignee", "--label"] {
        assert!(help.contains(phrase), "{help}");
    }
    assert_eq!(
        refused(&runtime, &registry, &["issue", "new", "--editor"]),
        "gh issue create --editor: not available in this environment (needs an interactive terminal)"
    );
    for (args, reason) in [
        ("-t T --body-file body.md", pipe),
        ("-t T -F -", "nothing was piped"),
        ("-t T -b B -F -", "cannot be used with"),
        ("-b B", "supply --title"),
        ("-t T", "supply --body"),
        ("", "supply --title TEXT, --body TEXT or --body-file -"),
        ("-t T -b B --typo", "--typo"),
    ] {
        let words = ["issue", "create", "-R", "octo/hello"]
            .into_iter()
            .chain(args.split_whitespace())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let outcome = runtime
            .block_on(registry.run_command("gh", &words, false))
            .unwrap();
        let message = match outcome {
            CommandRunOutcome::Failed { error } => {
                assert_eq!(error.code, "usage");
                error.message
            }
            CommandRunOutcome::Rendered {
                status: 2,
                stdout,
                stderr,
            } if stdout.is_empty() => stderr,
            other => panic!("{args}: {other:?}"),
        };
        assert!(message.contains(reason), "{args}: {message}");
    }
}

#[test]
fn a_command_that_is_absent_answers_with_one_line_and_no_usage_page() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for verb in [
        "view",
        "create",
        "edit",
        "delete",
        "upload",
        "delete-asset",
        "download",
        "verify",
        "verify-asset",
    ] {
        let line = format!(
            "gh release {verb}: not available here. For tags and publication times, use gh release list -R OWNER/REPO."
        );
        assert_eq!(
            refused(
                &runtime,
                &registry,
                &["release", "-R", "octo/hello", verb, "v1", "--web"]
            ),
            line
        );
    }
    for (command, line) in [
        (
            "pr comment 7 -R o/r",
            "gh pr comment: not available here. Use gh issue comment N; it works on pull requests.",
        ),
        ("gist list", "gh gist: not available here."),
        (
            "label create --color ff0000",
            "gh label: not available here.",
        ),
        ("project view 7 --web", "gh project: not available here."),
        ("secret set TOKEN", "gh secret: not available here."),
        ("cs list", "gh codespace: not available here."),
        ("browse", "gh browse: not available here."),
        ("org list", "gh org: not available here."),
        ("status", "gh status: not available here."),
        (
            "pr close 7 -R octo/hello",
            "gh pr close: not available here.",
        ),
        (
            "pr -R octo/hello ready 7",
            "gh pr ready: not available here.",
        ),
        ("repo fork --clone", "gh repo fork: not available here."),
        ("repo help fork", "gh repo fork: not available here."),
        (
            "repo autolink list",
            "gh repo autolink: not available here.",
        ),
    ] {
        let argv: Vec<_> = command.split_whitespace().collect();
        assert_eq!(refused(&runtime, &registry, &argv), line, "gh {command}");
    }
    for entry in unavailable::entries().expect("valid refusal registry") {
        if !matches!(entry.kind, unavailable::Kind::Absent) {
            continue;
        }
        let words: Vec<_> = entry.command.split_whitespace().collect();
        let line = refused(&runtime, &registry, &words);
        assert!(
            line.starts_with(&format!("gh {}: not available here.", entry.command)),
            "{line}"
        );
        assert!(!line.contains('\n'), "{line}");
        let asked = [&words[..], &["--help"]].concat();
        assert_eq!(refused(&runtime, &registry, &asked), line);
        let helped = [&["help"], &words[..]].concat();
        assert_eq!(refused(&runtime, &registry, &helped), line);
    }
}

#[test]
fn broker_host_cache_preserves_the_real_component_root_page_byte_for_byte() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let root = page(&runtime, &registry, &["--help"]);
    let cached = registry.command_word_help();
    eprintln!("broker-host =0.58.0 cached {} root bytes", root.len());
    assert_eq!(cached.get("gh"), Some(&root));
    assert!(!cached["gh"].contains("[--help truncated"));
}

#[test]
fn non_help_usage_and_refusal_selection_remain_unchanged_in_the_real_component() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let run = |words: &[&str]| {
        let argv: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
        let native = provider::with_port(NoHttp, || {
            dekopon_provider_sdk::__typed_run_command::<Gh>(&argv, false)
        });
        [
            serde_json::from_str::<CommandRunOutcome>(&native).expect("native outcome"),
            runtime
                .block_on(registry.run_command("gh", &argv, false))
                .expect("import-free non-help command"),
        ]
    };
    for (argv, usage) in [
        (
            vec!["auth", "git-credential", "--definitely-a-typo"],
            "Usage: gh auth git-credential [OPTIONS]",
        ),
        (vec!["bogus"], "Usage: gh [OPTIONS] <COMMAND>"),
        (
            vec!["pr", "view", "--web"],
            "Usage: gh pr view [OPTIONS] --repo <OWNER/REPO> <NUMBER>",
        ),
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "octo/hello",
                "--definitely-a-typo",
                "--web",
            ],
            "Usage: gh pr view [OPTIONS] --repo <OWNER/REPO> <NUMBER>",
        ),
    ] {
        for outcome in run(&argv) {
            let CommandRunOutcome::Rendered {
                stdout,
                stderr,
                status,
            } = outcome
            else {
                panic!("clap usage must take precedence over refusal: {argv:?}")
            };
            assert_eq!(status, 2, "{argv:?}");
            assert!(stdout.is_empty(), "{argv:?}");
            let usage_lines: Vec<_> = stderr
                .lines()
                .filter(|line| line.starts_with("Usage:"))
                .collect();
            assert!(!usage_lines.is_empty(), "{argv:?}: {stderr}");
            for line in usage_lines {
                assert_eq!(line, usage, "{argv:?}");
            }
        }
    }
    for (argv, refusal) in [
        (
            vec!["auth", "git-credential"],
            "gh auth git-credential: not available in this environment (needs a local git checkout)",
        ),
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "octo/hello",
                "--jq",
                ".title",
                "--web",
            ],
            "gh pr view --web: not available in this environment (needs a browser or local application)",
        ),
        (
            vec!["pr", "view", "7", "-R", "octo/hello", "--jq", ".title"],
            "cannot use `--jq` without specifying `--json`",
        ),
        (
            vec!["search", "prs", "term"],
            "gh search: name --owner or -R; there is no global search here",
        ),
    ] {
        for outcome in run(&argv) {
            let CommandRunOutcome::Failed { error } = outcome else {
                panic!("registry refusal must remain selected: {argv:?}")
            };
            assert_eq!(error.code, "usage", "{argv:?}");
            assert_eq!(error.message, refusal, "{argv:?}");
        }
    }
}

#[test]
fn an_error_raised_before_a_command_is_read_still_shows_the_help_for_it() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for (argv, help) in [
        (
            &["--unknown"][..],
            "Usage: gh [OPTIONS] <COMMAND>\n\nCommands:\n  api            Read a finite REST route",
        ),
        (
            &["--secret=bad", "auth"],
            "Usage: auth [OPTIONS] <COMMAND>\n\nCommands:\n  status  Read quota, token expiration, and scopes\n",
        ),
        (
            &["--secret=bad", "pr", "view"],
            "Usage: gh pr view [OPTIONS] --repo <OWNER/REPO> <NUMBER>\n\nArguments:\n  <NUMBER>\n",
        ),
        (
            &["--secret=bad", "pr", "checkout"],
            "Usage: checkout\n\nNot available in this environment:\n  gh pr checkout (needs a local git checkout)\n",
        ),
    ] {
        let argv: Vec<_> = argv.iter().map(|word| (*word).to_owned()).collect();
        let CommandRunOutcome::Rendered { stderr, status, .. } = runtime
            .block_on(registry.run_command("gh", &argv, false))
            .expect("import-free usage error")
        else {
            panic!("a usage error must be rendered: {argv:?}")
        };
        assert_eq!(status, 2, "{argv:?}");
        assert!(stderr.contains(help), "{argv:?}: {stderr}");
    }
}

#[test]
fn flags_the_real_gh_has_and_this_grammar_does_not_declare_are_named_on_their_help() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for (argv, lines) in [
        (
            &["pr", "checks", "--help"][..],
            &["gh pr checks --required (not built)"][..],
        ),
        (
            &["pr", "merge", "--help"],
            &[
                "gh pr merge --admin (not built)",
                "gh pr merge --author-email (not built)",
                "gh pr merge --auto (not built)",
                "gh pr merge --delete-branch (not built)",
                "gh pr merge --disable-auto (not built)",
                "gh pr merge --queue (not built)",
            ],
        ),
        (
            &["repo", "read-file", "--help"],
            &["gh repo read-file --output (needs a local filesystem)"],
        ),
        (
            &["repo", "view", "--help"],
            &["gh repo view --branch (not built)"],
        ),
    ] {
        let help = page(&runtime, &registry, argv);
        let listed = help
            .split_once("Not available in this environment:\n")
            .unwrap_or_else(|| panic!("{argv:?} has no unavailable list: {help}"))
            .1;
        for line in lines {
            assert!(
                listed.lines().any(|candidate| candidate.trim() == *line),
                "{argv:?} must list {line}: {help}"
            );
        }
    }
}

#[test]
fn jq_help_covers_every_json_output_command_and_explains_bare_lists() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for command in [
        "api",
        "auth status",
        "run list",
        "run view",
        "workflow list",
        "cache list",
        "pr list",
        "pr view",
        "pr checks",
        "issue list",
        "issue view",
        "repo read-file",
        "repo read-dir",
        "repo view",
        "repo list",
        "release list",
        "search prs",
        "search issues",
        "search repos",
        "search code",
        "search commits",
    ] {
        let argv: Vec<_> = command.split_whitespace().chain(["--help"]).collect();
        let help = page(&runtime, &registry, &argv);
        assert!(
            help.contains("-q, --jq <EXPR>")
                && help.contains("Filter the JSON with a jq expression"),
            "{help}"
        );
        assert!(!help.contains("Pipe the output to jq"));
        if matches!(
            command,
            "pr list" | "issue list" | "repo list" | "release list"
        ) || command.starts_with("search ")
        {
            assert!(
                help.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains("A note on stderr tells when there is more"),
                "{help}"
            );
        }
        if matches!(command, "run list" | "workflow list" | "cache list") {
            assert!(
                help.contains(
                    "--jq filters the list of selected rows without the coverage envelope."
                ),
                "{help}"
            );
        }
    }
}

#[test]
fn run_help_lists_its_json_fields_and_says_workflow_path_is_not_in_real_gh() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for (verb, last) in [
        ("list", "wallClockSeconds"),
        ("view", "completedJobDurationSeconds"),
    ] {
        let help = page(&runtime, &registry, &["run", verb, "--help"])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let fields = help
            .split_once("JSON fields: ")
            .unwrap_or_else(|| panic!("run {verb} lists no fields: {help}"))
            .1
            .split_whitespace()
            .next()
            .unwrap();
        assert!(fields.split(',').any(|field| field == "workflowPath"));
        assert!(fields.split(',').any(|field| field == last), "{fields}");
        assert!(help.contains("GitHub's own gh has no such field"), "{help}");
    }
}

#[test]
fn each_help_page_states_where_this_gh_differs_from_the_real_one() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for (group, command, limit) in [
        ("issue", "comment", "4096 bytes"),
        ("pr", "merge", "4096 bytes"),
        ("pr", "review", "4096 bytes"),
        ("repo", "write-file", "4096 bytes"),
        ("pr", "list", "512 bytes"),
        ("issue", "list", "512 bytes"),
        ("search", "prs", "512 bytes"),
        ("search", "issues", "512 bytes"),
        ("search", "repos", "512 bytes"),
        ("search", "commits", "512 bytes"),
        ("search", "code", "512 bytes"),
    ] {
        let help = page(&runtime, &registry, &[group, command, "--help"]);
        assert!(help.contains(limit), "{help}");
    }
    let create = page(&runtime, &registry, &["pr", "create", "--help"]);
    assert!(
        create.contains("16 KiB") && !create.contains("Body text, up to 4096"),
        "{create}"
    );
    for (argv, phrases) in [
        (
            &["api", "--help"][..],
            &[
                "Only graphql takes -f, -F, --input, --paginate, --slurp and --silent; other routes refuse them",
                "REST routes, one GET each: user, users/LOGIN, repos/O/R/branches, repos/O/R/branches/BRANCH, repos/O/R/commits/REF.",
                "?per_page= takes 1 to 100, 30 if omitted; stderr gives the command for the next page",
                "gh api 'repos/example-org/example-config/branches?per_page=100'",
                "a request is at most 64 KiB",
                "-F reads no @file except query=@-",
                "fills in no {owner} or {repo}",
                "declares $endCursor and selects pageInfo{hasNextPage endCursor}",
                "Only the outermost list pages; a longer list inside each row is cut, and only its totalCount shows it",
                "a null requestedReviewer is a team this credential can't see",
                "Reviews by a User are the human ones",
                "reviewDecision is whether the branch's rules still require an approval",
                "(not yet limited by operation or repository)",
                "Filter the JSON with a jq expression",
            ][..],
        ),
        (
            &["pr", "list", "--help"],
            &[
                "--json has no reviewRequests, reviews or reviewDecision; the review query in gh api --help has them.",
                "With --search or --app, --json cannot return headRefName, headRefOid, baseRefName, baseRefOid. Use gh pr view 7 -R o/r --json headRefName (one GET).",
                "-S is:merged",
                "At most 100; 30 if omitted",
                "Filter the JSON with a jq expression",
            ],
        ),
        (
            &["pr", "view", "--help"],
            &[
                "These --json fields need gh.pull-request.read-linked, and one of them makes the whole read need it:\n  statusCheckRollup (or use gh pr checks NUMBER -R OWNER/REPO), commits, closingIssuesReferences, projectCards, projectItems\n",
                "--json files warns on stderr if the number listed differs from the reported count.",
                "--json reviewRequests reports how many requested reviewers it left out.",
                "--comments shows issue comments only. Use --json reviews for reviews.",
            ],
        ),
        (
            &["pr", "diff", "--help"],
            &[
                r"Read the full filtered diff for one pull request",
                r"Prints the full filtered diff GitHub returned. Save it with gh pr diff 7 -R acme/widgets | fs put pr.diff to reread the same hunks after a push.",
                r"When the repository has an AGENTS.md, CLAUDE.md or REVIEW.md in its root or in a folder above a changed file, stderr names each one with its size at the base commit and the command to read it: read them before judging the change. The lookup makes it three requests; if it fails, the diff still prints and stderr says why.",
                r"gh pr diff 12 -R o/r | head -n 200",
                r"gh pr diff 12 -R o/r | rg '^\+.*TODO'",
                r"gh pr diff 12 -R o/r --name-only | wc -l",
            ],
        ),
        (
            &["auth", "status", "--help"],
            &["One GET reports the quotas shared by this login. Try gh auth status --json limits"],
        ),
        (
            &["repo", "read-file", "--help"],
            &[
                "A path GitHub doesn't find costs one more request, a lookup of the repository, and the error says which:",
                "\"HTTP 404: OWNER/REPO is visible to this credential, but path P is not at ref R (default branch B)\", or \"... is not on the default branch B\" without --ref: the path or the ref is wrong.",
                "\"HTTP 404: this credential does not see repository OWNER/REPO\": the owner or name is wrong, or the credential has no access to it.",
                "\"HTTP 404: not found, or not visible to this credential; the repository lookup that would tell which failed: REASON\": REASON says why.",
                "\"endpoint GET /repos/... returned an invalid resource: field F ...\": GitHub's reply lacked or mangled field F.",
            ],
        ),
        (
            &["repo", "read-dir", "--help"],
            &[
                "Omit PATH or use . to list the repository root.",
                "A path GitHub doesn't find costs one more request, a lookup of the repository, and the error says which:",
                "\"HTTP 404: OWNER/REPO is visible to this credential, but path P is not at ref R (default branch B)\", or \"... is not on the default branch B\" without --ref: the path or the ref is wrong.",
                "\"HTTP 404: this credential does not see repository OWNER/REPO\": the owner or name is wrong, or the credential has no access to it.",
                "\"HTTP 404: not found, or not visible to this credential; the repository lookup that would tell which failed: REASON\": REASON says why.",
                "\"endpoint GET /repos/... returned an invalid resource: field F ...\": GitHub's reply lacked or mangled field F.",
            ],
        ),
        (
            &["issue", "list", "--help"],
            &["At most 100; 30 if omitted", "-S is:closed"],
        ),
        (&["repo", "list", "--help"], &["At most 100; 30 if omitted"]),
        (
            &["search", "prs", "--help"],
            &[
                "At most 100; 30 if omitted",
                "Words to find; optional",
                "The one user or organization to search",
                "gh search prs --owner example-org --state open",
                "Usually one request, at most ten.",
            ],
        ),
        (
            &["search", "issues", "--help"],
            &["gh search issues --owner example-org --state open"],
        ),
        (
            &["search", "repos", "--help"],
            &["gh search repos --owner example-org"],
        ),
        (
            &["search", "commits", "--help"],
            &[
                "Words to find; optional with --author",
                "gh search commits --owner example-org --author octocat",
            ],
        ),
        (
            &["search", "code", "--help"],
            &[
                "At most 100; 30 if omitted",
                "gh search code parse_config --owner example-org",
                "GitHub indexes only the default branch",
                "changes unique to a pull request won't appear",
                "10 code searches per minute for the whole account",
            ],
        ),
        (
            &["cache", "list", "--help"],
            &[
                "At most 100; 30 if omitted",
                "Use --json id to see coverage.",
            ],
        ),
        (
            &["cache", "delete", "--help"],
            &["Up to 11 reads and 20 deletes.", "check deletedIds"],
        ),
        (
            &["issue", "comment", "--help"],
            &["Up to 10 lookups and one mutation.", "edited or created"],
        ),
        (&["run", "list", "--help"], &["At most 100; 20 if omitted"]),
        (
            &["workflow", "list", "--help"],
            &[
                "At most 100; 50 if omitted",
                "Use --json id to see coverage.",
            ],
        ),
    ] {
        let help = page(&runtime, &registry, argv);
        for phrase in phrases {
            assert!(help.contains(phrase), "{argv:?} must say {phrase}: {help}");
        }
        assert!(!help.contains("IDEA-"), "{argv:?}: {help}");
    }
    let root = page(&runtime, &registry, &["--help"]);
    assert!(!root.contains("IDEA-"), "{root}");
}

#[test]
fn the_component_lists_each_proposal_step_with_cost_limits_example_and_next_command() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    for (group, verb, phrases) in [
        (
            "repo",
            "create-branch",
            &[
                "one POST",
                "40-hex",
                "1–256 bytes",
                "gh.branch.read",
                "gh repo commit",
            ][..],
        ),
        (
            "repo",
            "commit",
            &[
                "five requests",
                "1–100",
                "64 KiB",
                "512 KiB",
                "100644",
                "100755",
                "executable bit",
                "gh pr create",
            ],
        ),
        (
            "pr",
            "create",
            &[
                "one POST",
                "16 KiB",
                "--draft",
                "--body-file",
                "no local checkout",
                "gh pr view",
            ],
        ),
    ] {
        let menu = page(&runtime, &registry, &[group, "--help"]);
        assert!(
            menu.lines()
                .any(|line| line.split_whitespace().next() == Some(verb)),
            "{menu}"
        );
        let help = page(&runtime, &registry, &[group, verb, "--help"]);
        eprintln!("{help}");
        assert!(help.contains("example-org/example-config"));
        for phrase in phrases {
            assert!(help.contains(phrase), "{phrase} missing from {help}");
        }
    }
}

#[test]
fn the_rerun_help_and_red_check_skill_say_how_to_judge_a_failed_check_and_allow_one_rerun() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let help = page(&runtime, &registry, &["run", "rerun", "--help"]);
    eprintln!("{help}");
    for fact in [
        "rerun once and only the failed jobs",
        "gh run rerun 7 -R octo/hello --failed",
        "A pass on the same commit means the test is flaky",
        "report it by the test's name",
        "gh-red-check skill",
        "Costs 4 requests, 5 with --job",
    ] {
        assert!(help.contains(fact), "{fact} missing from {help}");
    }
    for argv in [&["help", "actions"][..], &["actions"]] {
        let actions = page(&runtime, &registry, argv);
        eprintln!("{actions}");
        assert!(actions.contains("gh-red-check skill"), "{actions}");
    }

    let skill = include_str!("../skills/gh-red-check/SKILL.md");
    assert!(skill.lines().count() <= 60);
    for fact in [
        "## 1. Read the failure",
        "Broken on the default branch",
        "Only a pass on the same commit proves a flake",
        "## 3. Rerun once",
        "Above 1, it has had its rerun",
        "A pass after a rerun is not \"all green\"",
        "the flaky test's full name",
    ] {
        assert!(skill.contains(fact), "{fact} missing from the skill");
    }
    let commands: Vec<_> = skill
        .split(['`', '\n', '|'])
        .map(str::trim)
        .filter(|text| text.starts_with("gh "))
        .collect();
    assert_eq!(commands.len(), 8, "{commands:?}");
    for command in commands {
        let argv: Vec<_> = command
            .replace("\"TEST NAME\"", "TEST")
            .replace("OWNER/REPO", "octo/hello")
            .replace("RUN", "7")
            .replace(" N ", " 3 ")
            .split_whitespace()
            .skip(1)
            .map(str::to_owned)
            .collect();
        let outcome = runtime
            .block_on(registry.run_command("gh", &argv, false))
            .expect("command");
        assert!(
            matches!(outcome, CommandRunOutcome::Proposed { .. }),
            "{command}: {outcome:?}"
        );
    }
}

#[test]
fn pr_edit_shows_both_directions_and_refuses_mixed_or_unsupported_edits_before_proposal() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = registry(&runtime);
    let help = page(&runtime, &registry, &["pr", "edit", "--help"]);
    eprintln!("{help}");
    assert!(help.contains("gh pr edit 7 -R octo/hello --add-label team:blue,ready"));
    assert!(
        help.contains("gh pr edit https://github.com/octo/hello/pull/7 --remove-label team:blue")
    );
    for flag in ["--add-label", "--remove-label"] {
        let args = ["pr", "edit", "7", "-R", "octo/hello", flag, "a, b"];
        assert_eq!(
            refused(&runtime, &registry, &args),
            "gh pr edit: remove leading or trailing whitespace from label 2"
        );
        let too_many = ["a"; 21].join(",");
        let args = ["pr", "edit", "7", "-R", "octo/hello", flag, &too_many];
        assert!(refused(&runtime, &registry, &args).contains("supply 1–20"));
    }
    assert!(help.contains("first spelling and order"));
    assert!(help.contains("leading or trailing whitespace"));
    for (command, message) in [
        (
            "7 -R octo/hello --remove-label a --add-label b",
            "run --add-label first, then run gh pr edit again with --remove-label",
        ),
        (
            "7 -R octo/hello",
            "supply --add-label NAME or --remove-label NAME",
        ),
        (
            "7 --add-label ready",
            "use NUMBER -R OWNER/REPO or https://github.com/OWNER/REPO/pull/NUMBER",
        ),
        (
            "0 -R octo/hello --add-label ready",
            "use a pull request number from 1 to 1000000",
        ),
        (
            "abc -R octo/hello --add-label ready",
            "use a numeric pull request ID (invalid digit found in string)",
        ),
        (
            "https://github.com/octo/hello/pull/7 -R octo/other --add-label ready",
            "-R conflicts with the pull request URL. Use the URL alone",
        ),
        (
            "https://github.com/octo/hello/issues/7 --remove-label ready",
            "use NUMBER -R OWNER/REPO or https://github.com/OWNER/REPO/pull/NUMBER",
        ),
        (
            "7 -R octo/hello --add-label first,,last",
            "supply 1–20 nonblank labels of up to 50 characters each, without controls or dot segments",
        ),
    ] {
        let args = ["pr", "edit"]
            .into_iter()
            .chain(command.split_whitespace())
            .collect::<Vec<_>>();
        assert_eq!(
            refused(&runtime, &registry, &args),
            format!("gh pr edit: {message}")
        );
    }
    for (flag, reason) in [
        ("--title", "not built"),
        ("--body", "not built"),
        ("--add-reviewer", "not built"),
        ("--remove-assignee", "not built"),
        ("--milestone", "not built"),
        ("--attach", "needs local file access"),
    ] {
        let args = [
            "pr",
            "edit",
            "7",
            "-R",
            "octo/hello",
            "--add-label",
            "ready",
            flag,
            "value",
        ];
        assert_eq!(
            refused(&runtime, &registry, &args),
            format!("gh pr edit {flag}: not available in this environment ({reason})")
        );
    }
}
