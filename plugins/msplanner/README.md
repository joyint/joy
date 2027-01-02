Keeps the items of a Joy project and the tasks of one Planner plan the same, in both directions. Only what Joy knows is synced; everything else in Planner stays as it is.

**Not tried yet:** so far nobody has used this plugin with the real Microsoft Planner. Signing in and syncing may not work as described here.

## Getting started

In the app you find the settings, the commands and the state on the plugin's page in the project. On the command line:

1. A manager adds the plugin to the project: `joy plugins enable msplanner`.
2. MS Planner needs a client ID, the name of a program registered at Microsoft; it does not come with one. On a platform an administrator enters it. On a computer you set it yourself: `joy msplanner config set client-id <CLIENT_ID>`.
3. Sign in with your Microsoft work account: `joy msplanner login`. Your browser opens. The sign-in counts for this project alone.
4. A manager copies the link to the plan in Planner and enters it, in quotes: `joy msplanner config set plan "<LINK>"`. The id of the plan works too; with an id you do not see, the answer lists your plans.
5. If your company has not approved MS Planner yet, the plugin's page and `joy msplanner status` have a text to forward to its IT. Until the approval nothing is synced; after it the sync starts by itself.
6. `joy msplanner sync` syncs now. While the app has the project open, it happens by itself.

Everybody who wants to sync installs the plugin and signs in. Several people may sync at the same time.

On a computer the browser has to run where Joy runs. On a machine without one you cannot sign in.

## Commands

| Command | What it does |
|---------|--------------|
| `login` | Opens Microsoft's sign-in page in your browser, and waits for you |
| `login --all-rights` | The same, but asks for all rights at once, where your company lets employees approve them |
| `logout` | Removes this project's Microsoft sign-in |
| `status` | Who is signed in, which plan is used, the last sync, what is in its way, and whether your company has approved |
| `sync` | Syncs now |

## Settings

| Setting | Meaning | Kind |
|---------|---------|------|
| `client-id` | The client ID of the program registered at Microsoft, one for the whole computer or platform | global |
| `plan` | The link to the plan the project is synced with, or its id; the same for everybody | project |
| `interval` | Minutes between two looks at Planner, 5 if nothing is set | project, own value |

A change in Joy goes to Planner at once. Planner does not report changes, so they are asked for at the interval.

## State on the plugin's page

The plugin checks its state when you open its page or the project's list of plugins. That starts no sync. It says that you are signed in, or what is missing:

- The client ID or the plan is not set.
- You have to sign in, because nobody is signed in, the sign-in has expired, the client ID has changed, or the account belongs to another company than the plan.
- Your company has not approved yet. The text for its IT is there to copy.
- It could not check, for example without a network.

## Status

| Joy | to Planner | Planner | back to Joy |
|-----|------------|---------|-------------|
| new, open | Not started | Not started | the item stays as it is; one that was further is open again |
| in-progress, review | In progress | In progress | in-progress |
| closed | Completed | Completed | closed |
| deferred | Completed | | |

## Priority

| Joy | to Planner | Planner | back to Joy |
|-----|------------|---------|-------------|
| low | Low | Low | low |
| medium | Medium | Medium | medium |
| high | Important | Important | high |
| critical, extreme | Urgent | Urgent | critical; an extreme item stays extreme |

## Other fields

| Field | to Planner | back to Joy |
|-------|------------|-------------|
| title, description | yes | yes |
| milestone | the bucket with the milestone's title, `No milestone` for items without one | yes; a bucket of another name says nothing about the milestone, and the task may stay in it |
| assignees | yes, found by their e-mail address | yes; somebody who is no member stays assigned in Planner alone |
| id, type, dependencies | below the description, as information | no |

Encrypted items are never synced. When an item is encrypted after it was synced, the plugin removes its title and description from the project's shared data and leaves its task alone: **the earlier text is still in Planner**, and in the history of the Git repository. `joy msplanner status` says how many items this concerns. Delete the task in Planner if the text must not stay there. When the item is decrypted, the sync goes on, and the title and description in Joy replace those in Planner.

## New and deleted

- Every open item gets a task. Closed and deferred items get none, but a task that is there is kept up to date.
- A task made in Planner becomes an item of type task. The plugin marks the task first, so that only one of several people makes the item. If that is interrupted, somebody else may take over after ten minutes.
- A task deleted in Planner deletes no item. It comes back when the item changes.
- An item deleted in Joy deletes no task.
- Two computers that sync a new item at almost the same moment can make two tasks for it. The sync says so, and you delete one.

## When both sides changed

Joy merges field by field. Where the same field was changed on both sides, the later change wins. Planner does not say when a task was changed, so its changes count as made now.

What the project does not allow the plugin, such as closing an item without the capability for it, stays undone, and Planner is set back to what the project says.

## Large projects

A large sync runs in parts. Every task is stored when it is done, and the next call goes on behind it. When Microsoft asks to wait, the plugin waits.

## Turning it off

`joy plugins disable msplanner` takes the plugin out of the project. Nothing is deleted in Planner, and there is no last sync.

## Permissions at Microsoft

| Permission | What for |
|------------|----------|
| `User.Read` | to see who signed in, and for which company |
| `offline_access` | so that you need not sign in every hour |
| `Tasks.ReadWrite` | the plans and tasks |
| `User.ReadBasic.All` | to find members by their e-mail address |

The sign-in asks for the first two. The plugin then asks for the other two without you, and that works once your company has approved them. An administrator does that once for the whole company, with the link in the text from `joy msplanner status`. The approval counts for one client ID: a company that uses Joy on a platform and on computers approves twice.

Some companies let employees approve such permissions themselves. Then `joy msplanner login --all-rights` is enough. In Microsoft's default for new tenants, `Tasks.ReadWrite` is [not among the permissions employees may approve](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies).

A plan and the account have to belong to the same company. Each project can use another company and another account. A sign-in belongs to the client ID it was made with; when that changes, everybody signs in again.

Only basic plans can be synced; Microsoft does not offer premium plans to other programs.

## For platform operators

Only administrators see these fields, in the administration of the platform. MS Planner comes without a client ID, so the platform needs a registration of its own.

1. Copy the return address from the administration. It has the form `<platform address>/auth/msplanner/callback`.
2. Register the program at Microsoft. In the [Microsoft Entra admin center](https://entra.microsoft.com), choose **Entra ID > App registrations > New registration**. Under **Supported account types**, choose **Multiple Entra ID tenants**, so that people of every company can sign in. After that, open **Authentication** under **Manage**, choose **Add Redirect URI** and **Mobile and desktop applications**, and enter the return address. Microsoft describes [the registration](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app) and [the return address](https://learn.microsoft.com/en-us/entra/identity-platform/how-to-add-redirect-uri).
3. Enter the client ID in the administration. Microsoft shows it as **Application (client) ID** on the **Overview** of the registration. Is a client secret needed? No.
4. Check it by signing in to Microsoft with the plugin in a project. Until an administrator has entered the client ID, the plugin says that it is missing. If your company's approval is missing, the plugin has the text to forward.

For a computer the steps are the same, with the return address `http://127.0.0.1`. Microsoft's page does not take this address in its text field; it has to be [entered in the application manifest](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#prefer-127001-over-localhost).
