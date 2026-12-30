# A pull request reviewer in Slack

Ask it "Summarize and lint PR 7 in example-org/example-config" in a direct message. It reads the pull
request, the diff, the checks and any file it needs, and answers there. It can't run your code. It
posts to GitHub only if you [let it](#let-it-post-a-review).

## Set it up and check it

You need `gh-provider.wasm` in the repository's root ([install](../../README.md#install)) and
`dekopon-brokerd`. No GitHub token or Slack app yet: a stand-in file will do. From the root:

```sh
umask 077
src=examples/pr-summarizer-linter
dir=$(mktemp -d)
mkdir "$dir/config" "$dir/assets"
install -m 600 gh-provider.wasm "$src/dekopon.yaml" "$src/gatewayd.yaml" "$dir/"
install -m 600 "$src/policies.cedar" "$dir/config/"
sed "s|/run/dekopon-assets|$dir/assets|" "$src/broker.yaml" > "$dir/config/broker.yaml"
sed "s|/run/dekopon-secrets|$dir|g" "$src/secret-map.yaml.example" > "$dir/secret-map.yaml"
```

The example uses a GitHub App. Make a stand-in for its key:

```sh
openssl genrsa -out "$dir/reader.pem" 2048
```

Or, for a personal access token, swap the login's source and make a stand-in for the token:

```sh
sed -e 's/^#pat //' -e '/^    source:$/,/^    bindings:$/ { /^    bindings:$/!d; }' \
  "$dir/secret-map.yaml" > "$dir/map" && mv "$dir/map" "$dir/secret-map.yaml"
printf %s synthetic-reader > "$dir/reader"
```

Then check it. This contacts nobody:

```sh
dekopon-brokerd check --materialized "$dir/config"
```

It should list the `reader` login with what it may do, and end with `ok`.

Don't start the App version to try it against a pretend GitHub. Pointing `baseUrl` elsewhere moves only
the plugin's requests: the broker still asks the real GitHub for the App's token.

## Connect GitHub and Slack

1. Move the directory somewhere permanent and private, outside any checkout. Set `dir` to its new path, and
   change the old path to it in `config/broker.yaml` and all through `secret-map.yaml`, the `#post` lines
   too. `assets` must hold nothing else.
2. In GitHub, [make the login](../../README.md#give-it-a-login) for your one repository, with read access to
   Pull requests, Contents, Actions, Commit statuses and, for an App, Checks. In `secret-map.yaml`, put
   the App's and the installation's IDs, the path of the real key or token file, which holds the bare
   value and nothing else, and your repository in place of `example-config` and `example-org/example-config`. Leaving out
   `repositories` gives the agent every repository the installation has, and leaving out `permissions`
   every permission.
3. In Slack, [create the app](https://github.com/dekopon-agents/dekopon/blob/main/docs/deploy.md#slack)
   and put its two tokens in the environment variables `gatewayd.yaml` names.
4. In the same `config/broker.yaml`, put the gateway's user ID in `identities`, and your Slack team and member IDs,
   in lower case, for `t0123abcd` and `u0123abcd`. In `gatewayd.yaml`, put the broker's user ID and your
   model.
5. In that directory, check both, then start them in two terminals. If one account runs both, anything else running as
   that account can use the agent's login too.

```sh
dekopon-brokerd check --materialized config
dekopon-gatewayd check gatewayd.yaml
dekopon-brokerd --config config
dekopon-gatewayd --config gatewayd.yaml
```

Now send the app a direct message. What a pull request says can steer the answer, so "no findings" isn't
an approval.

## Let it post a review

GitHub's permission to post a COMMENT review also allows approvals. So the reader
stays as it is, and a second token, with Pull requests: write on the one repository, is tied to
`gh.pull-request.comment`. The files hold that setup in lines that start with `#post` and `//post`:

```sh
for file in config/broker.yaml config/policies.cedar secret-map.yaml dekopon.yaml; do
  sed -e 's/^#post //' -e 's|^//post ||' "$dir/$file" > "$dir/new" && mv "$dir/new" "$dir/$file"
done
```

Put the token in the file `commenter` beside the reader's, check again, and restart both. The reviewer
is instructed to post only when asked. Once enabled, the broker allows it to post without checking
what you asked.

`#release` and `//release` lines turn on `gh release list` in the same way.

## Keep it to one organization

The secret map already limits the login to one repository. If you widen it,
[a policy](../fences/one-organization.cedar) can hold files, diffs, checks and runs to one organization. It
can't hold `gh.pull-request.read` or job logs: leave their two bindings narrow, and the token too.
