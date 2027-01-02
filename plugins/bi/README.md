Reports on the milestones, the pace and the remaining work of a Joy project. Joy BI only reads the project: it changes nothing, contacts no server and has no settings.

## Commands

| Command | What it shows |
|---------|---------------|
| `joy bi report` | The project over the last 8 weeks: the figures below, items done per week, remaining items by status, progress of the milestones |
| `joy bi milestone <ID>` | One milestone: the figures below, its likely end, burndown, remaining items by status, done by type, items done over time |
| `joy bi velocity <WINDOW>` | Items done in a window, compared with the window before |
| `joy bi group <FIELD>` | Remaining items counted by a field |

A window is a number from 1 to 120 and `h`, `d`, `w` or `m` for hours, days, weeks or months, such as `48h`, `30d`, `2w` or `3m`.

A field is `status`, `type`, `priority`, `assignee`, `milestone` or `tag`. An item with several assignees or tags counts once for each of them.

## The figures

| Figure | How it is counted |
|--------|-------------------|
| Remaining | Every item that is not closed, deferred ones included |
| In review | Items waiting for approval |
| Cycle time | Average days from the first time in progress until an item was closed, for items closed in the last 4 weeks |
| Done per week | Average over the last 4 weeks, compared with the 4 weeks before |
| Likely done | When the remaining items of a milestone are closed if the pace of the last 4 weeks goes on |

The burndown shows the remaining items over time. If the milestone has a target date, an ideal line down to that date is added.

Joy BI takes the times from the project's log. An item that was closed without an entry there counts as done, but appears in no window.
