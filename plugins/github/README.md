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
