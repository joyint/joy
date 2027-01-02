// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Draws what a plugin command answers in the terminal.

use joy_core::model::item::{ItemType, Status};
use joy_core::nodes::{Node, Scalar};
use unicode_width::UnicodeWidthStr;

use crate::color;
use crate::commands::ls::truncate_title;

const SPARKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The longest bar of a chart in columns.
const WIDEST_BAR: usize = 40;

pub fn print(node: &Node) {
    println!("{}", render(node, color::terminal_width()));
}

/// The title of the outermost group becomes the header, every other label a
/// section heading. Neighbouring values are aligned in columns.
fn render(node: &Node, width: usize) -> String {
    match node {
        Node::Group {
            label: Some(label),
            children,
            ..
        } => format!(
            "{}\n{}\n{}",
            color::header(&clean(label)),
            blocks(children, width).join("\n\n"),
            color::separator()
        ),
        other => blocks(std::slice::from_ref(other), width).join("\n\n"),
    }
}

fn blocks(nodes: &[Node], width: usize) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut rest = nodes;
    while let Some((node, others)) = rest.split_first() {
        let values = rest
            .iter()
            .take_while(|n| matches!(n, Node::Value { .. }))
            .count();
        if values > 0 {
            blocks.push(figures(&rest[..values]));
            rest = &rest[values..];
            continue;
        }
        rest = others;
        match node {
            Node::Group {
                label, children, ..
            } => {
                blocks.extend(label.as_deref().map(heading));
                blocks.extend(self::blocks(children, width));
            }
            Node::Table {
                label,
                hint,
                columns,
                rows,
                view,
            } => {
                let chart = match view.as_deref() {
                    Some("line" | "sparkline") => sparklines(columns, rows, width),
                    Some("bar" | "pie" | "ranking") => bars(columns, rows, width),
                    _ => table(columns, rows, width),
                };
                let lines = [
                    label.as_deref().map(heading),
                    hint.as_deref().map(clean),
                    Some(chart),
                ];
                let lines: Vec<String> = lines.into_iter().flatten().collect();
                blocks.push(lines.join("\n"));
            }
            Node::List { label, items, .. } => {
                let mut lines: Vec<String> = label.as_deref().map(heading).into_iter().collect();
                lines.extend(items.iter().map(|item| format!("- {}", text(item))));
                blocks.push(lines.join("\n"));
            }
            Node::Text { text } => blocks.push(wrapped(text, width)),
            Node::Copy { label, text } => {
                let lines = text.lines().map(clean).collect::<Vec<_>>().join("\n");
                let lines = [label.as_deref().map(heading), Some(lines)];
                blocks.push(lines.into_iter().flatten().collect::<Vec<_>>().join("\n"));
            }
            Node::Value { .. } => {}
        }
    }
    blocks
}

fn figures(values: &[Node]) -> String {
    let rows: Vec<[String; 3]> = values
        .iter()
        .filter_map(|node| match node {
            Node::Value {
                label,
                value,
                unit,
                hint,
                ..
            } => {
                let unit = unit.as_ref().map(|u| format!(" {u}")).unwrap_or_default();
                Some([
                    clean(label.as_deref().unwrap_or_default()),
                    clean(&format!("{}{unit}", text(value))),
                    clean(hint.as_deref().unwrap_or_default()),
                ])
            }
            _ => None,
        })
        .collect();
    let widest = |column: usize| rows.iter().map(|r| r[column].width()).max().unwrap_or(0);
    let (labels, figures) = (widest(0), widest(1));
    let lines: Vec<String> = rows
        .iter()
        .map(|[label, figure, hint]| {
            let label = color::label(&pad(label, labels));
            let figure = pad(figure, figures);
            if hint.is_empty() {
                format!("{label}  {}", figure.trim_end())
            } else {
                format!("{label}  {figure}  {}", color::inactive(hint))
            }
        })
        .collect();
    lines.join("\n")
}

/// One bar for each row, as long as its first figure. A second figure is the
/// whole the first is part of, and then the bar shows the share.
fn bars(columns: &[String], rows: &[Vec<Scalar>], width: usize) -> String {
    let figure = |row: &[Scalar], column: usize| match row.get(column) {
        Some(Scalar::Number(n)) => Some(n.max(0.0)),
        _ => None,
    };
    let parts = columns.len() > 2;
    let most = rows
        .iter()
        .filter_map(|row| figure(row, 1))
        .fold(0.0, f64::max);
    let names: Vec<String> = rows
        .iter()
        .map(|row| truncate_title(&cell(row, 0), width / 2))
        .collect();
    let amounts: Vec<String> = rows
        .iter()
        .map(|row| match row.get(2) {
            Some(all) if parts => format!("{} of {}", cell(row, 1), text(all)),
            _ => cell(row, 1),
        })
        .collect();
    let widest = |all: &[String]| all.iter().map(|t| t.width()).max().unwrap_or(0);
    let (name_width, amount_width) = (widest(&names), widest(&amounts));
    let room = width
        .saturating_sub(name_width + amount_width + 4)
        .clamp(1, WIDEST_BAR);
    let lines: Vec<String> = rows
        .iter()
        .zip(names.iter().zip(&amounts))
        .map(|(row, (name, amount))| {
            let whole = if parts { figure(row, 2) } else { Some(most) };
            let share = match (figure(row, 1), whole) {
                (Some(part), Some(whole)) if whole > 0.0 => (part / whole).min(1.0),
                _ => 0.0,
            };
            let length = (share * room as f64).round() as usize;
            let length = if share > 0.0 { length.max(1) } else { 0 };
            let bar = format!(
                "{}{}",
                color::success(&"█".repeat(length)),
                " ".repeat(room - length)
            );
            let column = columns.first().map_or("", String::as_str);
            format!(
                "{}  {bar}  {}",
                painted(column, name, name_width),
                pad_left(amount, amount_width)
            )
        })
        .collect();
    lines.join("\n")
}

/// One line of blocks for each column of figures, all on the same scale, with
/// the first and the last figure beside it. An empty cell is a gap.
fn sparklines(columns: &[String], rows: &[Vec<Scalar>], width: usize) -> String {
    let names: Vec<String> = columns.iter().skip(1).map(|c| clean(c)).collect();
    let name_width = names.iter().map(|n| n.width()).max().unwrap_or(0);
    let figure = |row: &Vec<Scalar>, column: usize| match row.get(column) {
        Some(Scalar::Number(n)) => Some(*n),
        _ => None,
    };
    let all = rows
        .iter()
        .flat_map(|row| (1..columns.len()).filter_map(move |column| figure(row, column)));
    let (least, most) = all.fold((0.0, 0.0), |(least, most): (f64, f64), n| {
        (least.min(n), most.max(n))
    });
    let block = |n: f64| {
        let share = if most > least {
            (n - least) / (most - least)
        } else {
            0.0
        };
        SPARKS[(share * 7.0).round() as usize]
    };
    // A longer row of figures than the line has room for is thinned out evenly.
    let room = width.saturating_sub(name_width + 24).max(8);
    let shown: Vec<&Vec<Scalar>> = if rows.len() <= room {
        rows.iter().collect()
    } else {
        (0..room)
            .map(|i| &rows[i * (rows.len() - 1) / (room - 1)])
            .collect()
    };
    let mut lines: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let figures: Vec<Option<f64>> = shown.iter().map(|r| figure(r, index + 1)).collect();
            let line: String = figures.iter().map(|n| n.map_or(' ', block)).collect();
            let mut known = figures.iter().flatten();
            let ends = match (known.next(), known.next_back()) {
                (Some(first), Some(last)) => format!("{} to {}", number(*first), number(*last)),
                (Some(only), None) => number(*only),
                _ => String::new(),
            };
            let line = if index == 0 {
                color::success(&line)
            } else {
                color::inactive(&line)
            };
            format!("{}  {line}  {ends}", color::label(&pad(name, name_width)))
        })
        .collect();
    if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        let span = format!("{} to {}", cell(first, 0), cell(last, 0));
        lines.push(format!(
            "{}  {}",
            " ".repeat(name_width),
            color::inactive(&span)
        ));
    }
    lines.join("\n")
}

fn table(columns: &[String], rows: &[Vec<Scalar>], width: usize) -> String {
    let widths: Vec<usize> = (0..columns.len())
        .map(|column| {
            let cells = rows.iter().map(|row| cell(row, column).width());
            let widest = cells.chain([clean(&columns[column]).width()]).max();
            widest.unwrap_or(0).min(width / 2)
        })
        .collect();
    let is_figure = |column: usize| {
        let mut cells = rows.iter().filter_map(|row| row.get(column));
        cells.all(|c| matches!(c, Scalar::Number(_) | Scalar::Null)) && !rows.is_empty()
    };
    let aligned = |text: &str, column: usize| {
        if is_figure(column) {
            pad_left(text, widths[column])
        } else {
            pad(text, widths[column])
        }
    };
    let mut head: Vec<String> = Vec::new();
    for (column, name) in columns.iter().enumerate() {
        let name = truncate_title(&clean(name).to_uppercase(), widths[column]);
        head.push(aligned(&name, column));
    }
    let mut lines = vec![color::label(head.join("  ").trim_end())];
    lines.extend(rows.iter().map(|row| {
        let mut cells: Vec<String> = Vec::new();
        for (column, name) in columns.iter().enumerate() {
            let shown = truncate_title(&cell(row, column), widths[column]);
            cells.push(if is_figure(column) {
                aligned(&shown, column)
            } else {
                painted(name, &shown, widths[column])
            });
        }
        cells.join("  ").trim_end().to_string()
    }));
    lines.join("\n")
}

/// A cell padded to its column; statuses and types in joy's own colours.
fn painted(column: &str, text: &str, width: usize) -> String {
    let coloured = match column {
        "status" => text.parse::<Status>().ok().map(|s| color::status(&s)),
        "type" => text.parse::<ItemType>().ok().map(|t| color::item_type(&t)),
        _ => None,
    };
    let gap = " ".repeat(width.saturating_sub(text.width()));
    format!("{}{gap}", coloured.unwrap_or_else(|| text.to_string()))
}

fn heading(label: &str) -> String {
    color::section(&clean(label))
}

fn cell(row: &[Scalar], column: usize) -> String {
    row.get(column).map(text).unwrap_or_default()
}

fn text(value: &Scalar) -> String {
    match value {
        Scalar::Text(text) => clean(text),
        Scalar::Number(n) => number(*n),
        Scalar::Bool(true) => "yes".to_string(),
        Scalar::Bool(false) => "no".to_string(),
        Scalar::Null => String::new(),
    }
}

fn number(n: f64) -> String {
    n.to_string()
}

/// A plugin's words on one line, without anything that steers the terminal.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

fn pad(text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(text.width())))
}

fn pad_left(text: &str, width: usize) -> String {
    format!("{}{text}", " ".repeat(width.saturating_sub(text.width())))
}

/// The lines of a text, broken between words.
fn wrapped(text: &str, width: usize) -> String {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in clean(paragraph).split_whitespace() {
            if !line.is_empty() && line.width() + 1 + word.width() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Output is no terminal here, so nothing is coloured.
    fn lines(node: &Node) -> Vec<String> {
        blocks(std::slice::from_ref(node), 60)
            .join("\n\n")
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn group(children: Vec<Node>) -> Node {
        Node::Group {
            label: None,
            children,
            view: None,
        }
    }

    #[test]
    fn neighbouring_values_stand_in_columns() {
        let node = group(vec![
            Node::value("Remaining", 15usize).with_hint("31 of 46 done"),
            Node::value("Cycle time", 1.5).with_unit("days"),
        ]);
        assert_eq!(
            lines(&node),
            [
                "Remaining   15        31 of 46 done",
                "Cycle time  1.5 days"
            ]
        );
    }

    #[test]
    fn a_bar_is_as_long_as_its_figure() {
        let node = Node::table(
            "Done per week",
            &["week from", "done"],
            vec![
                vec!["5 Oct".into(), 2usize.into()],
                vec!["12 Oct".into(), 4usize.into()],
                vec!["19 Oct".into(), 0usize.into()],
            ],
            "bar",
        );
        let expected = [
            "Done per week".to_string(),
            "-------------".to_string(),
            format!("5 Oct   {}{}  2", "█".repeat(20), " ".repeat(20)),
            format!("12 Oct  {}  4", "█".repeat(40)),
            format!("19 Oct  {}  0", " ".repeat(40)),
        ];
        assert_eq!(lines(&node), expected);
    }

    #[test]
    fn a_ranking_shows_the_part_of_the_whole() {
        let node = Node::table(
            "Done by type",
            &["type", "done", "all"],
            vec![
                vec!["task".into(), 10usize.into(), 20usize.into()],
                vec!["bug".into(), 3usize.into(), 3usize.into()],
            ],
            "ranking",
        )
        .with_hint("Effort: 9 of 14 points done");
        let expected = [
            "Done by type".to_string(),
            "------------".to_string(),
            "Effort: 9 of 14 points done".to_string(),
            format!("task  {}{}  10 of 20", "█".repeat(20), " ".repeat(20)),
            format!("bug   {}    3 of 3", "█".repeat(40)),
        ];
        assert_eq!(lines(&node), expected);
    }

    #[test]
    fn a_line_becomes_a_sparkline_with_gaps() {
        let node = Node::table(
            "Burndown",
            &["date", "remaining", "ideal"],
            vec![
                vec!["5 Oct".into(), 7usize.into(), 7usize.into()],
                vec!["12 Oct".into(), 5usize.into(), Scalar::from(3.5)],
                vec!["19 Oct".into(), Scalar::Null, 0usize.into()],
            ],
            "line",
        );
        assert_eq!(
            lines(&node),
            [
                "Burndown",
                "--------",
                "remaining  █▆   7 to 5",
                "ideal      █▅▁  7 to 0",
                "           5 Oct to 19 Oct",
            ]
        );
    }

    #[test]
    fn a_table_without_a_view_aligns_its_figures_right() {
        let node = Node::Table {
            label: None,
            hint: None,
            columns: vec!["name".into(), "items".into()],
            rows: vec![
                vec!["api".into(), 12usize.into()],
                vec!["website".into(), Scalar::Null],
            ],
            view: None,
        };
        assert_eq!(
            lines(&node),
            ["NAME     ITEMS", "api         12", "website"]
        );
    }

    #[test]
    fn a_text_breaks_between_words() {
        let node =
            Node::text("Nothing was done in the last 30 days. The last item was done on 18 Sep.");
        assert_eq!(
            lines(&node),
            [
                "Nothing was done in the last 30 days. The last item was done",
                "on 18 Sep.",
            ]
        );
    }

    #[test]
    fn a_text_to_copy_is_printed_as_it_is() {
        let long = "https://app.example.com/auth/github/callback https://app.example.com/more";
        let node = Node::copy(&format!("{long}\nsecond\u{1b}[2J line"));
        assert_eq!(lines(&node), [long, "second[2J line"]);
    }

    #[test]
    fn nothing_a_plugin_writes_steers_the_terminal() {
        let node = Node::text("safe\u{1b}[2J\u{7} text");
        assert_eq!(lines(&node), ["safe[2J text"]);
        assert_eq!(text(&Scalar::from("a\nb")), "a b");
    }

    #[test]
    fn the_outermost_group_has_a_header_and_a_closing_line() {
        let node = Node::group("Velocity, last 30 days", vec![Node::text("Nothing.")]);
        let text = render(&node, 60);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1..4].to_vec(),
            ["Velocity, last 30 days", lines[0], "Nothing."]
        );
        assert_eq!(lines[4], lines[0]);
    }
}
