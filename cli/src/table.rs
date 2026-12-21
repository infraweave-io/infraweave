use comfy_table::{Attribute, Cell, Color, ContentArrangement, Table};

pub const CLI_TABLE_PRESET: &str = "     ==             ";

/// ASCII borders with the same line between every row, including the header.
const SUMMARY_TABLE_PRESET: &str = "||--+-++|-+++++++++";

/// A bordered table for the summary files written by `--store-files`.
pub fn new_summary_table(header: &[(&str, Color)]) -> Table {
    let mut table = Table::new();
    table.load_preset(SUMMARY_TABLE_PRESET);
    table.set_content_arrangement(ContentArrangement::Disabled);
    // Follow the same rules as the rest of the output, such as NO_COLOR.
    table.force_no_tty();
    if colored::control::SHOULD_COLORIZE.should_colorize() {
        table.enforce_styling();
    }
    table.set_header(
        header
            .iter()
            .map(|(title, color)| Cell::new(title).fg(*color).add_attribute(Attribute::Bold)),
    );
    table
}

/// The table as text, or an empty string when it has no rows.
pub fn render_summary_table(table: &Table) -> String {
    if table.row_count() == 0 {
        return String::new();
    }
    format!("{table}\n")
}

pub fn new_cli_table() -> Table {
    let mut table = Table::new();
    table.load_preset(CLI_TABLE_PRESET);
    table.set_content_arrangement(ContentArrangement::Disabled);
    table
}

pub fn format_table_with_title(table: &Table, title: &str) -> String {
    let table_output = table.to_string();
    let visual_width = table_output
        .lines()
        .next()
        .map(|line| line.chars().count())
        .unwrap_or(0);

    let title_width = title.chars().count();
    let title_prefix = if visual_width >= title_width + 4 {
        let remaining = visual_width - title_width - 2;
        let left_padding = remaining / 2;
        let right_padding = remaining - left_padding;
        format!(
            "{} {} {}",
            "=".repeat(left_padding),
            title,
            "=".repeat(right_padding)
        )
    } else {
        title.to_string()
    };

    format!("{}\n{}", title_prefix, table_output)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: [(&str, Color); 2] = [
        ("Deployment id\n(Environment)", Color::DarkMagenta),
        ("Std output", Color::DarkBlue),
    ];

    #[test]
    fn summary_table_keeps_layout_of_multiline_cells() {
        colored::control::set_override(false);
        let mut table = new_summary_table(&HEADER);
        table.add_row(["s3/a\n(dev)", "+ resource {\n    name = \"å\"\n  }"]);
        table.add_row(["s3/b\n(dev)", "No changes."]);

        assert_eq!(
            render_summary_table(&table),
            r#"+---------------+----------------+
| Deployment id | Std output     |
| (Environment) |                |
+---------------+----------------+
| s3/a          | + resource {   |
| (dev)         |     name = "å" |
|               |   }            |
+---------------+----------------+
| s3/b          | No changes.    |
| (dev)         |                |
+---------------+----------------+
"#
        );
    }

    #[test]
    fn summary_table_without_rows_is_empty() {
        assert_eq!(render_summary_table(&new_summary_table(&HEADER)), "");
    }
}
