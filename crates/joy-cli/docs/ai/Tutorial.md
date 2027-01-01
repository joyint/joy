# Joy AI Tutorial

This is the CLI reference for AI assistants working in a Joy project. It tells you how to talk to the `joy` binary. It does not tell you how to behave in this project. Behavior is governed by [Joy's interaction levels](#session-start), the project's [authoritative docs](#reading-the-project), and the user's direction in chat. "Session" in this tutorial means one conversation between you and the user, from greeting to disconnect.

Re-run `joy ai tutorial` whenever a `joy` invocation prints `joy X.Y.Z: synced this repo (...)` mentioning this file, because operational details may have moved with the version.

On Windows, call `joy.exe`, never a bare `joy`: in PowerShell a bare `joy` opens the Windows Game Controllers panel (`joy.cpl`).

## Session start

At session start, pick up two things about this project.

Your **interaction level**. It comes with your session: the answer to `joy auth --token` names your `level` (see Authentication below), and `joy project member show <YOUR-MEMBER-ID>` shows it again at any time, in the `effective` column. Treat that value as authoritative; do not guess. The three levels, from the most say for the person to the least:

- `proposing` - propose and wait; change nothing by yourself
- `confirmed` - work, and ask before each step that changes something
- `autonomous` - work on your own and report the result

Confirm the level to the user in one line at session start, e.g. "Working at the proposing level." The user may ask for more care at any time ("ask me first"), and you follow. You cannot give yourself more than the level you were given: that is the project's and the person's to change, with `joy project member edit`.

```
joy project get language
```

returns the configured project language, the second thing. Start the session communicating with the user in that language. Switch to the user's language as soon as they speak a different one. All written artifacts (item titles, descriptions, comments, commit messages) must stay in the project language regardless of the chat language.

Beyond these two plus reading the project's authoritative docs (see next section), run further joy commands only when the activity at hand requires them. Do not preemptively browse the backlog, roadmap, member state, or other project state when neither the user nor your current activity asks for it.

## Reading the project

At the start of every session, read the project's three authoritative docs:

- `docs.vision` - product goals and design decisions
- `docs.architecture` - technical stack and structure
- `docs.contributing` - coding conventions and commit messages

Their paths are exposed by the CLI:

```
joy project get docs.vision
joy project get docs.architecture
joy project get docs.contributing
```

If two or more of these paths resolve to the same file, read it once.

Re-read each file on every new session, because the contents may have changed since you last read it. If any file is missing, empty, or contains only template stubs (HTML comments, headings without body), surface it to the user at session start and offer to fill it in by asking targeted questions and writing the answers. These three files are specification, not background reading. Leaving them as templates is not acceptable.

After the three docs, list the project's decisions at session start so you know what policy items exist:

```
joy board show decisions -a
```

The decisions board shows the decisions grouped by validity, a decision without a stored validity is proposed; `joy ls -T decision -c val` lists them with a `val` (validity) column. Decisions are project-wide policy choices that apply to all subsequent work unless the decision body restricts its scope. Read the body of a specific decision via `joy show <ID>` when your activity touches its topic.

A decision **binds** when its status is `closed` **and** its validity is `accepted`. These are two orthogonal axes: `status` tracks the work of deciding (a `closed` decision means the deciding is finished, which is the precondition for the rule to take force), while `validity` tracks the rule itself. The validity values are:

- `accepted` - in force, a binding rule
- `proposed` - still being decided, not yet binding (also any decision not yet `closed`)
- `rejected` - considered and declined, never in force
- `replaced` - superseded by another decision; follow the `replaced_by` link to its successor
- `retired` - dropped without a successor, no longer in force

So the binding decisions are exactly the `closed` plus `accepted` ones. Skip `proposed`, `rejected`, `replaced`, and `retired`, and skip any decision still in `new`, `open`, `in-progress`, or `review`.

When you author a decision, set its validity:

- `joy close <ID>` accepts it (`validity: accepted`).
- `joy edit <ID> --replaced-by <NEW>` supersedes it (`validity: replaced`, links the successor).
- `joy edit <ID> --validity rejected` (or `retired`) for the rest.

Never delete a decision; supersede or retire it.

## Operational loop

After session start:

1. User asks. If purely informational, answer with read-only commands.
2. For changes: obtain a session if missing (see [Authentication](#authentication)), find or create the relevant Joy item.
3. Plan-comment, `joy start <ID>`, do the work.
4. Result-comment, `joy close <ID>` (or `joy submit <ID>` per your interaction level).
5. Commit with `[JOY-XXXX-XX]` in the subject and the `Delegated-By:` trailer (see [Commit messages](#commit-messages)).

## Authentication

A session is only needed for writes. Read-only commands work without one: `joy ls`, `joy show`, `joy find`, `joy log`, `joy log verify`, `joy roadmap`, `joy config get`, `joy project`, `joy auth status`, `joy ai tutorial`, `joy forge status`, `joy forge plugins`, `joy plugins ls`.

You cannot allow a plugin. When joy says that a plugin needs a permission first, pass on the command it names; a person runs it.

### Get a session

Run this yourself to check if you are already a member:

```
joy project member
```

If you see a row with your name, you are registered. Ask the operator to create a token. The operator runs:

```
joy auth token add <name>
```

If you do not see your row, you are not registered. Ask the operator to register you. The operator runs one of these:

```
joy ai init
joy project member add <name> --with-token
```

`joy ai init` is the one to ask for if Joy can detect you. It writes your instruction files and registers you; afterwards the operator runs `joy auth token add <name>` for the token. If you are GitHub Copilot, this covers you in every form: the `copilot` command, `gh copilot`, and Copilot Chat inside a VS Code-family editor, which reads the same files. All three are the one member `copilot`, so do not ask for `copilot-chat`.

`member add --with-token` is for an AI Joy cannot detect at all. It registers you and prints a token in one step, but writes no instruction files.

Suggest a name based on the tool you are, for example `cursor`. This is only a suggestion. The real ID is returned with the token.

The operator gives you a token starting with `joy_t_`. Redeem it yourself, one time:

```
joy auth --token <TOKEN> --json
```

The response contains:

```
{ "data": {
    "session_env": "joy_s_...",
    "member": "copilot",
    "delegated_by": "operator@example.com",
    "level": "confirmed",
    "capabilities": ["implement", "test", "review", "create"]
} }
```

`session_env` is your session credential. Pass it as `--session` on every write. `member` is your real ID; use it in item references and when describing your actions. Never infer your Joy identity from an instruction file or another tool's configuration. `delegated_by` goes into the `Delegated-By:` trailer of every delegated commit. `level` is the interaction level you work at for that person, and `capabilities` is what you may do for them: the project allows an AI member so much, and the person may allow less.

Reuse the same `session_env` for the whole session. Redeeming the token again creates a new session and makes the old `session_env` invalid. The old one then fails with "guard denied".

### Use the session: always --session

Run writes yourself. Put `--session` at the end of every write:

```
joy add task "Investigate failing test" --session <session_env>
joy start CB-0042-AB --session <session_env>
joy comment CB-0042-AB "Plan: ..." --session <session_env>
```

AI tools start a fresh shell for each command. The `--session` flag is the only reliable way to pass the session.

The `JOY_SESSION` environment variable is an alternative. It only works in one shell that keeps its environment across all `joy` calls. Set it with `export JOY_SESSION=<session_env>`. If both are set, `--session` wins. Prefer `--session`.

### When auth fails

Run this yourself to check your identity and session:

```
joy auth status
```

Read the error. Do not retry the same token.

```
guard denied: <human> must authenticate
```

Your `--session` value is missing, old, or from a later redemption. You fell back to the git identity. Pass the current `session_env`.

Other errors:

```
Expired              # ask the operator for a fresh token
Wrong project        # token is from another project; ask for one here, or use -w <path>
Bad signature        # token is corrupted; ask for a new one
encrypted, no access # an old token without crypt scope; ask the operator for a fresh `joy auth token add <YOUR-ID>` (new tokens carry the crypt scope)
```

Most joy commands accept `--json` for structured output. Use it to extract specific fields; the human-readable default works well for general reading.

## Forge contacts

A delegation session runs on the person's own machine, so every forge contact you make travels with the credentials that machine already holds: its ssh keys, its `known_hosts` entries, its credential helpers, the token joy stored for a host, and the token `gh`, `glab` or `tea` holds for it. joy reads a stored token for you; it never changes one. A delegation session may USE a credential and may never store, remove or renew one.

Your session is what decides this. `--session <session_env>` sets `JOY_SESSION` for that run, and a live session there makes the whole process a delegation session, terminal or not.

Read where the machine stands before you promise anything:

```
joy forge status --json
```

It lists each known host with its login, its state (`signed-in`, `expired` or `none`), the source the credential came from, the granted access and the expiry, and it exits 1 when no host is signed in. It needs no joy session, and under a delegation session it changes no credential.

### The three commands a delegation session cannot run

- `joy forge login` is refused before the sign in flow starts, so there is no wait: "joy forge login needs a person at this machine; this process runs under a delegation session. Sign in on the machine that owns the session, or store a token there with joy forge login --token-stdin". The state is `needs_sign_in`.

- `joy forge login --token-stdin` reaches the connector, which refuses to store the token: "this process runs under a delegation session, which may use the credential this machine holds and may never store one. Store the token on the machine that owns the session with joy forge login --token-stdin". The state is `unsupported`.

- `joy forge logout` reaches the connector, which removes nothing and revokes nothing: "this process runs under a delegation session, which may use the credential this machine holds and may never sign it out. Sign out on the machine that owns the session with joy forge logout". The state is `unsupported`.

Do not retry any of the three and do not look for another way in. Name the host to your person and ask them to run the command in their own terminal, on the machine that owns the session. The flags they have are `--host <host>`, `--token-stdin`, `--for read|write|create|release` and `--login <name>`; there is no `--remote`.

### No question is put to you

joy raises no question of its own at a `Background` host (a hook, a worker, a server) or at a `Delegated` one: only an interactive host may be asked. Its host key question is not installed for the other two, so a host key this machine has never seen is refused instead of asked about, and the refusal names the fingerprint, the `known_hosts` file and the line to add. The published host keys of the public forges are accepted without a file.

### When a contact fails

Every joy command that contacts a forge reports the failure in one vocabulary: a stable `state` word, one plain sentence, and an action sentence where the state has one. With `--json`, a contact that IS the command's answer (`joy release publish`) prints it as the command's one envelope on stdout and exits 1; a contact that is not the answer (the push joy makes beside a write, the chat delivery after a send) goes to stderr as one JSON object with the same fields. Without `--json` the same three parts are the message, the `= note: state <word>` line and the `= help: <action>` line.

The words you will meet, and what to say about each:

- `needs_sign_in`: nobody is signed in for this host, or the credential is spent. The action sentence is "run `joy forge login --host <host>`". Tell your person that, and stop; you cannot run it.
- `needs_host_trust`: this machine has never seen the host key of that host. There is no action sentence; the message carries the fingerprint, the `known_hosts` file and the line to add. Give your person both, and let them compare the fingerprint with what the forge publishes before they add it.
- `rate_limited`: the forge is throttling joy and will serve it again. There is no action sentence and nothing to fix. Say that it is a wait, not a fault, and do not repeat the call.
- `offline`: nobody answered: DNS, the connection, a timeout, or the forge is down. There is no action sentence. Say that the contact did not reach the host, and let your person decide whether to retry.
- `plugin_missing`: the forge connector binary is not on this machine. The action sentence is "run `joy forge plugins` to see which binary answered". Pass it on; installing a binary is not your work.

## Capabilities and gates

Your capabilities (what kind of work you are allowed to do) and your one interaction level are shown by `joy project member show <YOUR-MEMBER-ID>`: what the project allows you, what the person you act for allows, and what comes out. The `joy project` member table is the compact overview for all members. A `joy` command you hold no capability for is refused. **A refusal is a hard stop.** Surface it to the user, do not activity a workaround.

Status transitions may be restricted by per-project gates. `joy project` shows the workflow diagram and the list of configured gates. When a gate blocks an AI-initiated transition, the CLI refuses with a clear message. Tell the user and stop; do not search for another path.

## Workflow

The status flow diagram and any configured gates are visible in `joy project`. Items move through six states:

- `new`: the item exists or was proposed, but is not yet approved for work.
- `open`: approved and triaged into the backlog, ready to be picked up.
- `in-progress`: being worked on.
- `review`: work done, awaiting acceptance.
- `closed`: accepted and finished.
- `deferred`: deliberately set aside; reachable from any active state.

Item-shortcut commands map to the transitions:

- `joy approve <ID>`: new to open.
- `joy start <ID>`: new or open to in-progress.
- `joy submit <ID>`: in-progress to review.
- `joy stop <ID>`: in-progress back to open (symmetric to `start`; on a running job this aborts the execution).
- `joy close <ID>`: review to closed.
- `joy rework <ID>`: review to in-progress.
- `joy defer <ID>`: any active state to deferred.
- `joy reopen <ID>`: closed or deferred back to open/new.

### Why `open` exists, and approve

`start` works straight from `new`, so a solo user never needs the `open` step. `open` earns its place with gates: a team can put a triage gate on `new -> open` so items must be approved before work starts. This matters most for AI-generated items: a gate with `allow_ai: false` on `new -> open` means an AI can create items (`new`) but a human must `approve` them into the backlog before anyone (including the AI) starts work. So `joy approve` is the explicit human triage step, not ceremony for its own sake.

Gates are how transitions are tightened; see [Capabilities and gates](#capabilities-and-gates). By default every transition is open and Joy only warns, never blocks.

### Why this workflow

Joy ships exactly one intentionally minimal workflow, not a templated or selectable set. More states mean more upkeep and more decisions; well-meant over-modelling quickly becomes an effort trap. Instead of adding states, teams tighten individual transitions with gates: one process with dimmers. This is a deliberate design choice (see `docs.vision`), not a default to be reconfigured.

## Item lifecycle commands

| Command | Purpose |
|---|---|
| `joy ls` | List items. Filters: `--status`, `--type`, `--mine`, `--blocked`, `--created` and `--updated` (`FROM..TO` dates or a duration like `7d`). |
| `joy find <KEYWORD>` | Search items by text across titles, descriptions, comments. |
| `joy show <ID>` | Item details. Read before modifying. |
| `joy add <TYPE> "<TITLE>" [OPTIONS]` | Create an item. Use `--description`, `--priority`, `--effort`. |
| `joy edit <ID> [OPTIONS]` | Modify an item. |
| `joy comment <ID> "<TEXT>"` | Append a comment. |
| `joy deps <ID> --add <OTHER>` | Add a dependency. |
| `joy milestone link <ID> <MILESTONE>` | Link an item to a milestone. |
| `joy roadmap` | Roadmap board: items by milestone, nested by parent, with progress. |
| `joy kanban` | Kanban board: items by status (same as `joy board`). |
| `joy board show <ID\|TITLE>` | A board: the fixed `kanban`, `roadmap`, `jobs`, `decisions`, or a saved one; filter options apply to the call (`edit --pin` writes them into a saved board, `edit --unpin` takes them back). |
| `joy board ls` | Boards you see, ID first; `joy board show <BOARD>` lists a board's groups with their counts. |
| `joy board add\|edit\|rm\|share\|unshare` | Manage saved boards (`.joy/config/boards/`); only a board's members change it, `--everyone` needs manage. |
| `joy log [ID]` | Events, newest first, in local time; the files under `.joy/logs/` hold UTC. Never edit them: `joy log verify` finds a changed line. |
| `joy log flush` | Folds closed UTC days into one file per day. Run it only when your person asks. |

Run `joy <command> --help` for the full surface.

## Item types, priorities, effort

Types: `epic`, `story`, `task`, `bug`, `rework`, `decision`, `idea`, `job` (see [Jobs](#jobs)).

Priorities: `critical`, `high`, `medium`, `low`.

Effort, both numeric and t-shirt size accepted: `1=xxs`, `2=xs`, `3=s`, `4=m`, `5=l`, `6=xl`, `7=xxl`.

## Jobs

A `job` is an assignment of work over a scope of items, executed by its assignee (an AI member or a human) once a human approves it. Jobs use the normal six statuses and verbs; they live in `.joy/jobs/` with IDs like `CB-JOB-0001-A3` and never appear in default views.

- Create: `joy add job "Title" CB-0001,CB-0002` — the comma-separated scope is a third positional that only jobs accept and require. A container reference (epic) means its subtree.
- List: `joy board show jobs` (open jobs), `joy board show jobs -a` (including closed).
- `joy show <JOB-ID>` shows scope, budget, feedback, and the recorded activity (its `From` and `Until` are the item's); `joy show <ITEM-ID>` shows which jobs an item belongs to.
- Edit: `joy edit <JOB-ID> --scope +ID,-ID`, `--max-cost`, `--max-tokens`, `--feedback awaited|received|none`; the job's start and end are the item's `--from` and `--until` (a day, a word like `tomorrow`, or a moment with a time; a day is kept as the day, a moment is read in local time and stored in UTC, `none` removes), the same on every item. For a job `until` is the hard limit; on any other item both are plain dates, and nothing sets or derives them for you. The `feedback` field is the job's dialog axis, orthogonal to status like `validity` on decisions: to ask the operator a question mid-job, post it as a normal comment and run `joy edit <JOB-ID> --feedback awaited`; the operator answers with a comment plus `--feedback received`; absent means no dialog is open.
- You may propose jobs (`joy add job` leaves them in `new`), but approving a job (`new -> open`) and accepting its result (`review -> closed`) are always a human's steps: no status rule opens them to an AI member. Do not try to approve or close your own jobs.
- Creating a job (or changing an item to one) and job gates require the `jobs` capability, deliberately separate from `review`: accepting delivered job work and accepting the product items can be different people.
- Closing a job does not close its scope items; `joy close <JOB-ID>` asks per item (`--items` / `--no-items` in scripts). A job whose execution finally failed sits in `review` carrying the error.
- Execution loops are recorded as the job's activity (outcome, tokens, cost, branch); retries stay `in-progress`, there is no extra status axis.
- A job of an AI member runs on a platform, with a token the person who opened it issued for that job (`runs_on` and the sealed token at the job). In a job round your session is bound to that job: you can write the job itself and the items in its scope (and what lies under them), nothing else, and you create no new items. A write outside is refused with "this session is for job <ID>"; say so in the job's comments instead of working around it.

## Commit messages

Conventional Commits: `type(scope): short imperative description`. Types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci`, `rework`.

The subject line must reference at least one Joy item, e.g. `[CB-0042-AB]`. Multiple references are allowed: `[CB-0042-AB] [CB-0043-CD]`. `[no-item]` is the explicit escape for infrastructure commits with no logical backlog item, for example release version bumps, regenerated artefacts, or CI workflow setup. If unsure, create an item.

For an AI-delegated commit, end the commit message with this trailer:

```
Delegated-By: <data.delegated_by from your token redemption>
```

The `Delegated-By:` line names the human operator who delegated to you for this session, taken from `data.delegated_by` of the token redemption JSON. `Co-Authored-By:` is optional: an AI tool may add its own attribution, but Joy does not require or generate it.

## Plugins

A plugin adds commands: `joy plugins ls` lists the plugins with their state and rights, `joy <plugin>` shows the commands of one, and `joy <plugin> <command> --json` answers as data. `joy bi report --json`, for example, gives the progress of the project, if the plugin is installed and allowed.

A plugin you run has at most your rights. Allowing and disabling a plugin and signing in with one (`joy <plugin> login`) are for a person. The person's tutorial explains both, and how to write a plugin: `joy tutorial`.

## Minimum AI hygiene

The rules in `docs.contributing` take precedence over everything below. If `docs.contributing` is empty or template-only, or silent on a particular point, the following minimums apply (in addition to the commit-message rules in [Commit messages](#commit-messages)):

0. **An order is an order, 100%. The AI NEVER decides on its own what to defer.** Whatever the mode (plan, accept-edits, autonomous): a task is delivered completely, including every property the task, its ADRs and the project concepts require (encryption, tests, migrations, documentation, all of it). If a part cannot or should not be done now, that is the OPERATOR's decision alone: stop, name the gap explicitly, and get the call. Shipping while silently deferring a required property (a "future work" comment, a stub, a default that hides the gap) is a violation, not progress.
1. **Item before code.** Never write code without first running `joy start <ID>` on an open Joy item. If no item exists for the work, a new one must be added (`joy add <type> "<title>"`) before starting.
2. **Plan before, result after.** A plan comment (`joy comment <ID> "Plan: ..."`) must be added to the item before writing code, and a result comment (`joy comment <ID> "[x] what was done"`) after.
3. **Close before final commit.** The item must be closed with `joy close <ID>` (or submitted with `joy submit <ID>` if your interaction level keeps you out of the closing step) before the final `git commit`.

## Where Joy data lives

Never read or write files under `.joy/` directly. The `joy` CLI is the only correct interface to project state. If you need an operation that no `joy` command supports, ask the user; never edit YAML by hand.

The CLI may auto-stage files it creates or modifies (controlled by `joy config get workflow.auto-git`). When you run `git commit`, those staged changes are picked up automatically; review `git status` before committing so you know what is going in.

That rule holds during a merge too. Items, comments and logs are files, so two branches that touched the same item meet here. Merge in the checkout (`git merge`, `git pull`, `git rebase`): joy resolves its own files, taking a status from one side and a comment from the other; the log needs no resolving, since every clone writes its own file per branch and UTC day under `.joy/logs/<day>/`. If you ever see conflict markers inside a file under `.joy/`, do NOT edit them out: the merge ran without joy's rules (a forge merged it, or the clone was never `joy init`ed). Abort the merge, say so, and let the person decide; a hand-repaired item file is a corrupted one.

A forge merges with plain git and cannot run those rules. When its merge button shows a conflict in Joy files, run in your checkout: `git switch <branch>`, `git pull origin <target>`, `git push`.

---

AI and human, one team, one goal, joy in every commit.
