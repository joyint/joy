Sign in to GitLab and see your projects. Works with gitlab.com and with your own GitLab.

## Settings

You need none of these for the public servers. Set them with `joy gitlab config set <SETTING> <VALUE> --server <ADDRESS>`; they are yours on this machine and need no project.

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

Only administrators see these fields, in the administration of the platform. Joy's own registration at GitLab belongs to joy on a computer and is never used on a platform, so the platform needs a registration of its own.

1. Copy the return address from the administration. It has the form `<platform address>/auth/gitlab/callback`.
2. Register the program at GitLab. Open **Preferences > Applications** of the account, or **Settings > Applications** of the group that should own the program, and choose **Add new application**. Enter the return address as the callback. Scopes: Tick `api` and `write_repository`. Reading alone needs only `read_api` and `read_repository`.
3. Enter the client ID in the administration. Is a client secret needed? Yes. Keep **Confidential** ticked; GitLab shows the secret once after saving. Enter it there too.
4. Check it by signing in to GitLab on the platform. Until an administrator has done this, the sign-in says that an administrator has to set it up first.
