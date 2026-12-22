@id("proposal-agent")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"agent.prompt",
       resource == Dekopon::Agent::"content-writer")
when { context.via == "content-write-gateway" };

@id("proposal-branch")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.branch.create",
       resource == Dekopon::Provider::"gh")
when { context.via == "content-write-gateway" && context.agent == "content-writer" };

@id("proposal-branch-fence")
forbid(principal, action == Dekopon::Action::"gh.branch.create", resource)
when { context has request }
unless { context.request.method == "POST"
    && context.request.url.host == "api.github.com"
    && context.request.url.path == "/repos/example-org/example-config/git/refs"
    && !(context.request.url has query)
    && context.request has body
    && context.request.body has ref
    && context.request.body.ref like "refs/heads/proposals/*" };

@id("proposal-commit")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.commit.create",
       resource == Dekopon::Provider::"gh")
when { context.via == "content-write-gateway" && context.agent == "content-writer" };

@id("proposal-commit-fence")
forbid(principal, action == Dekopon::Action::"gh.commit.create", resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && !(context.request.url has query)
    && ((context.request.method == "GET"
         && (context.request.url.path like "/repos/example-org/example-config/git/ref/heads/*"
             || context.request.url.path like "/repos/example-org/example-config/git/commits/*"))
        || (context.request.method == "POST"
            && (context.request.url.path == "/repos/example-org/example-config/git/trees"
                || context.request.url.path == "/repos/example-org/example-config/git/commits"))
        || (context.request.method == "PATCH"
            && context.request.url.path like "/repos/example-org/example-config/git/refs/heads/proposals/*")) };

@id("proposal-pull")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.pull-request.create",
       resource == Dekopon::Provider::"gh")
when { context.via == "content-write-gateway" && context.agent == "content-writer" };

@id("proposal-pull-fence")
forbid(principal, action == Dekopon::Action::"gh.pull-request.create", resource)
when { context has request }
unless { context.request.method == "POST"
    && context.request.url.host == "api.github.com"
    && context.request.url.path == "/repos/example-org/example-config/pulls"
    && !(context.request.url has query)
    && context.request has body
    && context.request.body has head
    && context.request.body.head like "proposals/*"
    && context.request.body has base
    && context.request.body.base == "main" };

@id("proposal-source")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"secret.use",
       resource == Dekopon::Secret::"drn:secret:prod/github/proposals")
when { ["gh.branch.create", "gh.commit.create", "gh.pull-request.create"].contains(context.capability)
    && context.provider == "gh" && context.sink == "httpBearer"
    && context has via && context.via == "content-write-gateway"
    && context has agent && context.agent == "content-writer" };
