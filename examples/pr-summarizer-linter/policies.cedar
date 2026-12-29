@id("maintainer-may-prompt-pr-summarizer-linter")
permit(principal == Dekopon::Principal::"maintainer",
       action == Dekopon::Action::"agent.prompt",
       resource == Dekopon::Agent::"pr-summarizer-linter")
when { context has via && context.via == "dekopon-gatewayd"
    && context has transportKind && context.transportKind == "slack"
    && context has transport && context.transport == "workspace-slack" };

@id("pr-summarizer-linter-gh-surface")
permit(principal == Dekopon::Principal::"maintainer",
       action in [Dekopon::Action::"gh.content.read",
//release                   Dekopon::Action::"gh.release.list",
                  Dekopon::Action::"gh.pull-request.read",
                  Dekopon::Action::"gh.pull-request.diff",
                  Dekopon::Action::"gh.pull-request.status",
                  Dekopon::Action::"gh.run.list",
                  Dekopon::Action::"gh.run.read",
                  Dekopon::Action::"gh.actions.logs.read"],
       resource == Dekopon::Provider::"gh")
when { context has agent && context.agent == "pr-summarizer-linter"
    && context has via && context.via == "dekopon-gatewayd"
    && context has transportKind && context.transportKind == "slack"
    && context has transport && context.transport == "workspace-slack" };

@id("review-reader")
permit(principal == Dekopon::Principal::"maintainer",
       action == Dekopon::Action::"secret.use",
       resource == Dekopon::Secret::"drn:secret:example/github/reader")
when { ["gh.content.read", "gh.pull-request.read", "gh.pull-request.diff",
//release         "gh.release.list",
        "gh.pull-request.status", "gh.run.list", "gh.run.read", "gh.actions.logs.read"].contains(context.capability)
    && context.provider == "gh" && context.sink == "httpBearer"
    && context.agent == "pr-summarizer-linter" && context.via == "dekopon-gatewayd"
    && context has transportKind && context.transportKind == "slack"
    && context has transport && context.transport == "workspace-slack" };

//post @id("post-review")
//post permit(principal == Dekopon::Principal::"maintainer",
//post        action == Dekopon::Action::"gh.pull-request.comment",
//post        resource == Dekopon::Provider::"gh")
//post when { context has agent && context.agent == "pr-summarizer-linter"
//post     && context has via && context.via == "dekopon-gatewayd"
//post     && context has transportKind && context.transportKind == "slack"
//post     && context has transport && context.transport == "workspace-slack" };

//post @id("review-commenter")
//post permit(principal == Dekopon::Principal::"maintainer",
//post        action == Dekopon::Action::"secret.use",
//post        resource == Dekopon::Secret::"drn:secret:example/github/commenter")
//post when { context.capability == "gh.pull-request.comment"
//post     && context.provider == "gh" && context.sink == "httpBearer"
//post     && context.agent == "pr-summarizer-linter" && context.via == "dekopon-gatewayd"
//post     && context has transportKind && context.transportKind == "slack"
//post     && context has transport && context.transport == "workspace-slack" };
