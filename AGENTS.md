# Guidance for coding agents

[Core's guidance](https://github.com/dekopon-agents/dekopon/blob/main/AGENTS.md) applies here too. This
file has only what's particular to `gh`.

- The component never sets `authorization`, and no input, output or error carries any part of a token.
  The broker adds the login to the request.
- No input names the server. `baseUrl` is the owner's setting, so a model can't choose where a call goes.
- A command that would need more methods, more requests or another permission gets a capability of its
  own. Never widen an existing one: everybody who granted it would be granting the new power unasked.
  `gh.graphql.execute` is the one passthrough.
- Record GitHub's answers only with `cassette record --upstream gh=https://api.github.com --listen
  127.0.0.1:PORT`, with `baseUrl` set to `http://127.0.0.1:PORT/gh`. It blanks the login. Then replace the
  email addresses of commit authors. Run the tests once with `GH_CASSETTE_TOKEN` set to the token you recorded
  with: they then search the recordings for pieces of it.
- A test of the component fails when `DEKOPON_PROVIDER_COMPONENT` isn't set. Never skip it, or fall back to
  a file that happens to be there.
- A test that sends a request checks the whole address, that there was exactly one, and that the guest
  set no `authorization`.
- A change to a capability or a setting updates `examples/` in the same pull request.
- Versions stay as they are on `main`. The "Release from main" workflow sets them, and each release needs
  the owner's yes.

The tests need the built component. CI also runs the format, lint and licence checks in
[provider-workflows](https://github.com/dekopon-agents/provider-workflows).

```console
git clone --depth 1 https://github.com/dekopon-agents/provider-workflows ../provider-workflows
../provider-workflows/build.sh
DEKOPON_PROVIDER_COMPONENT="$PWD/gh-provider.wasm" cargo test --locked --workspace
```
