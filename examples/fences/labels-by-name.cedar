// GitHub may create a label that doesn't exist yet, and a label can start a workflow, so name the ones the
// agent may use. They're added one at a time, in the order given: one that starts work goes last.
// A label with a space or a slash can't be removed: the broker sends no login to a path with % in it.
@id("add-named-labels")
forbid(principal, action == Dekopon::Action::"gh.pull-request.label-add", resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && !(context.request.url has query)
    && ((context.request.method == "GET"
         && context.request.url.path like "/repos/octo/hello/pulls/*")
        || (context.request.method == "POST"
            && context.request.url.path like "/repos/octo/hello/issues/*/labels"
            && context.request has body
            && context.request.body has labels
            && (context.request.body.labels == ["team:blue"]
                || context.request.body.labels == ["ready"]))) };

@id("remove-named-labels")
forbid(principal, action == Dekopon::Action::"gh.pull-request.label-remove", resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && !(context.request.url has query)
    && ((context.request.method == "GET"
         && context.request.url.path like "/repos/octo/hello/pulls/*")
        || (context.request.method == "DELETE"
            && (context.request.url.path like "/repos/octo/hello/issues/*/labels/team:blue"
                || context.request.url.path like "/repos/octo/hello/issues/*/labels/ready"))) };
