// Take out the actions you don't grant. The diff also asks /graphql for the repository's guides, and no
// policy can see which repository that names: the token's own reach is the limit. gh.pull-request.read
// does the same, and job logs come from GitHub's storage, so neither is listed here.
@id("pr-summarizer-linter-stays-in-my-org")
forbid(principal,
       action in [Dekopon::Action::"gh.content.read",
                  Dekopon::Action::"gh.pull-request.diff",
                  Dekopon::Action::"gh.pull-request.status",
                  Dekopon::Action::"gh.run.list",
                  Dekopon::Action::"gh.run.read",
                  Dekopon::Action::"gh.pull-request.comment"],
       resource)
when { context has request }
unless { context.request.url.path like "/repos/my-org/*"
      || (action == Dekopon::Action::"gh.pull-request.diff" && context.request.url.path == "/graphql") };
