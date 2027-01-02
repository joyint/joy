Sign in to Gitea and see your repositories. Works with codeberg.org and with your own server.

> **Note:** This plugin is compatible with Forgejo.

## Settings

You need none of these for the public servers. Set them with `joy gitea config set <SETTING> <VALUE> --server <ADDRESS>`; they are yours on this machine and need no project.

| Setting | Meaning | Kind |
|---|---|---|
| `client-id` | The client ID of joy's app on your own server. Needed only for your own server, to sign in through the browser. | global, per server |
| `client-secret` | The client secret of that app, where the server asks for one. Asked for when you set it, never shown. | global, per server |
| `scopes` | The access the sign-in asks for, if you want something other than the default. Needed only for your own server. | global, per server |
| `api-address` | The address of the server's API, if it is not where joy looks. Needed only for your own server. | global, per server |
| `authorize-address` | The address where you approve the sign-in, if it is not where joy looks. Needed only for your own server. | global, per server |
| `token-address` | The address where joy gets the token after you approved, if it is not where joy looks. Needed only for your own server. | global, per server |

## For platform operators

Only administrators see these fields, in the administration of the platform. Joy's own registration at Gitea belongs to joy on a computer and is never used on a platform, so the platform needs a registration of its own.

1. Copy the return address from the administration. It has the form `<platform address>/auth/gitea/callback`.
2. Register the program at Gitea. Open **Settings > Applications** of your account, find **Manage OAuth2 Applications** and create one. On Codeberg and other Forgejo servers the place is the same. Enter the return address as the callback. Scopes: Gitea does not ask for scopes when the program is registered. The sign-in asks for `read:user` and `write:repository`.
3. Enter the client ID in the administration. Is a client secret needed? Yes. Keep **Confidential Client** ticked; the secret is shown once after saving. Enter it there too.
4. Check it by signing in to Gitea on the platform. Until an administrator has done this, the sign-in says that an administrator has to set it up first.
