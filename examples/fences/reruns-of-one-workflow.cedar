// Name both the file and the events: a test workflow may deploy on a push, and a deploy workflow may
// start on pull requests. The POST's own path names only a run, so it's the read of the workflow's
// runs, which comes first, that tells one workflow from another.
// Releases through 0.21.0 skip that read, so this policy cannot restrict them to one workflow.
@id("change-only-test-runs")
forbid(principal,
       action in [Dekopon::Action::"gh.run.rerun",
                  Dekopon::Action::"gh.run.cancel",
                  Dekopon::Action::"gh.run.force-cancel"],
       resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && ((context.request.method == "GET"
         && !(context.request.url has query)
         && (context.request.url.path == "/repos/octo/hello"
             || context.request.url.path like "/repos/octo/hello/actions/runs/*"
             || context.request.url.path like "/repos/octo/hello/actions/jobs/*"))
        || (context.request.method == "GET"
            && context.request.url.path == "/repos/octo/hello/actions/workflows/ci.yml/runs"
            && context.request.url has query
            && (context.request.url.query like "event=pull_request&*"
                || context.request.url.query like "event=merge_group&*"))
        || (context.request.method == "POST"
            && !(context.request.url has query)
            && (context.request.url.path like "/repos/octo/hello/actions/runs/*"
                || context.request.url.path like "/repos/octo/hello/actions/jobs/*"))) };
