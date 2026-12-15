use comfy_table::{ContentArrangement, Table};

pub const CLI_TABLE_PRESET: &str = "     ==             ";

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
