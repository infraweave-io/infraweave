use comfy_table::{Cell, ColumnConstraint, Width};
use env_common::ALLOWED_TRACKS;
use log::error;

use crate::table::new_cli_table;

pub async fn handle_list(json: bool) {
    if json {
        let tracks: Vec<&str> = ALLOWED_TRACKS.iter().copied().collect();
        match serde_json::to_string_pretty(&tracks) {
            Ok(json_str) => println!("{}", json_str),
            Err(e) => {
                error!("Failed to serialize tracks to JSON: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    let mut table = new_cli_table();
    let columns = vec![("Track", ColumnConstraint::LowerBoundary(Width::Fixed(12)))];
    let mut header = Vec::with_capacity(columns.len());
    let mut constraints = Vec::with_capacity(columns.len());
    let mut column_names = Vec::with_capacity(columns.len());
    for (name, constraint) in columns {
        header.push(Cell::new(name));
        constraints.push(constraint);
        column_names.push(name);
    }
    table.set_header(header);
    table.set_constraints(constraints);
    for track in ALLOWED_TRACKS {
        let mut row = Vec::with_capacity(column_names.len());
        for name in &column_names {
            let cell = match *name {
                "Track" => Cell::new(track),
                _ => Cell::new(""),
            };
            row.push(cell);
        }
        table.add_row(row);
    }
    println!("{}", table);
}
