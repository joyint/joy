Sign in to GitHub, see your repositories and publish releases. Works with github.com and with your own GitHub Enterprise Server.

## Settings

You need none of these for the public servers. Set them with `joy github config set <SETTING> <VALUE> --server <ADDRESS>`; they are yours on this machine and need no project.

| Setting | Meaning | Kind |
|---|---|---|
| `client-id` | The client ID of joy's app on your own server. Needed only for your own server, to sign in through the browser. | global, per server |
| `client-secret` | The client secret of that app, where the server asks for one. Asked for when you set it, never shown. | global, per server |
| `scopes` | The access the sign-in asks for, if you want something other than the default. Needed only for your own server. | global, per server |
| `api-address` | The address of the server's API, if it is not where joy looks. Needed only for your own server. | global, per server |
| `authorize-address` | The address where you approve the sign-in, if it is not where joy looks. Needed only for your own server. | global, per server |
| `token-address` | The address where joy gets the token after you approved, if it is not where joy looks. Needed only for your own server. | global, per server |
| `device-address` | The address where a code to type in is requested, if it is not where joy looks. Needed only for your own server. | global, per server |

## For platform operators

Only administrators see these fields, in the administration of the platform. Joy's own registration at GitHub belongs to joy on a computer and is never used on a platform, so the platform needs a registration of its own.

1. Copy the return address from the administration. It has the form `<platform address>/auth/github/callback`.
2. Register the program at GitHub. Open **Settings > Developer settings > OAuth Apps** of the account or organization that should own the program, and choose **New OAuth App**. Enter the return address as the callback. Scopes: GitHub does not ask for scopes when the program is registered. The sign-in asks for `repo` and `user:email`.
3. Enter the client ID in the administration. Is a client secret needed? Yes. Choose **Generate a new client secret**. Enter it there too.
4. Check it by signing in to GitHub on the platform. Until an administrator has done this, the sign-in says that an administrator has to set it up first.
