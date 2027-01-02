Keeps the items of a Joy project and the tasks of one Planner plan the same, in both directions. Only what Joy knows is synced; everything else in Planner stays as it is.

**Not ready yet:** signing in to Microsoft is not possible in this version, so nothing can be synced.

## Getting started

1. A manager adds the plugin to the project: `joy plugins enable msplanner`.
2. Sign in with your Microsoft work account: `joy msplanner login`. It opens your browser. The sign-in counts for this project alone.
3. A manager copies the link to the plan in Planner and enters it, in quotes: `joy msplanner config set plan "<LINK>"`. The id of the plan works too; with an id you do not see, the answer lists your plans.
4. If your company has not approved MS Planner yet, `joy msplanner status` has a text to forward to its IT. Until the approval nothing is synced; after it the sync starts by itself.
5. `joy msplanner sync` syncs now. While the app has the project open, it happens by itself.

Everybody who wants to sync installs the plugin and signs in. Several people may sync at the same time.

The browser has to run on the same computer as Joy. On a machine without one you cannot sign in.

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
| `plan` | The link to the plan the project is synced with, or its id; the same for everybody | project |
| `interval` | Minutes between two looks at Planner, 5 if nothing is set | project, own value |

A change in Joy goes to Planner at once. Planner does not report changes, so they are asked for at the interval.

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

A platform signs people in with its own registration at Microsoft. Only administrators see the fields named here.

1. **Copy the return address.** It is on the plugin's page in the platform's administration.
2. **Register the program at Microsoft.** In the [Microsoft Entra admin center](https://entra.microsoft.com), choose **Entra ID** > **App registrations** > **New registration**. Under **Supported account types**, choose **Multiple Entra ID tenants**, so that people of every company can sign in. After that, open **Authentication** under **Manage**, choose **Add Redirect URI** and **Mobile and desktop applications**, and enter the return address. The plugin needs no client secret. Microsoft describes [the registration](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app) and [the return address](https://learn.microsoft.com/en-us/entra/identity-platform/how-to-add-redirect-uri).
3. **Enter the values.** Copy the **Application (client) ID** from the registration's **Overview** into the field for the client ID on the plugin's page.
4. **Check by signing in.** Sign in to Microsoft with the plugin in a project. If the approval of your company is missing, the plugin's status says so and has the text to forward.
