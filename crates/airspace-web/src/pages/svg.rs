use std::f64::consts::TAU;
use std::fmt::Write as _;

use super::fmt;
use crate::html::Html;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cell {
    Busy,
    Kept,
    Held,
    Free,
}

#[allow(
    clippy::cast_precision_loss,
    reason = "The drawing uses fractional angles in a 200-unit view box"
)]
pub fn ring(cells: &[Cell], outer: f64, inner: f64, gap_degrees: f64) -> Html {
    let mut paths = String::new();
    let segment = 360.0 / cells.len() as f64;
    let gap = gap_degrees.clamp(0.0, segment);
    for (index, cell) in cells.iter().enumerate() {
        let class = match cell {
            Cell::Busy => "busy",
            Cell::Kept => "kept",
            Cell::Held => "held",
            Cell::Free => "free",
        };
        let start = index as f64 * segment + gap / 2.0;
        let end = start + segment - gap;
        let outer_start = coordinate(outer, start);
        let inner_end = coordinate(inner, end);
        let outward = arc_path(outer, start, end, 1);
        let inward = arc_path(inner, end, start, 0);
        let _ = write!(
            paths,
            r#"<path class="t {class}" d="M{outer_start}{outward}L{inner_end}{inward}Z"/>"#,
        );
    }
    Html::raw(paths)
}

fn coordinate(radius: f64, angle: f64) -> String {
    let (sin, cos) = angle.to_radians().sin_cos();
    format!("{:.2} {:.2}", 100.0 + radius * sin, 100.0 - radius * cos)
}

fn arc_path(radius: f64, start: f64, end: f64, sweep: u8) -> String {
    let span = (end - start).abs();
    let destination = coordinate(radius, end);
    if span >= 360.0 {
        // A full turn needs two arcs because an SVG arc with coincident endpoints is empty.
        let middle = coordinate(radius, f64::midpoint(start, end));
        format!(
            "A{radius} {radius} 0 0 {sweep} {middle}A{radius} {radius} 0 0 {sweep} {destination}"
        )
    } else {
        let large = u8::from(span > 180.0);
        format!("A{radius} {radius} 0 {large} {sweep} {destination}")
    }
}

pub fn arc(fraction: f64, radius: f64) -> String {
    let circumference = radius.max(0.0) * TAU;
    let length = circumference * fraction.clamp(0.0, 1.0);
    format!("{length:.1} {circumference:.1}")
}

pub fn bar32(used: u32, total: u32) -> Html {
    let steps = (u64::from(used.min(total)) * 32 + u64::from(total / 2))
        .checked_div(u64::from(total))
        .unwrap_or(0);
    Html::raw(format!(
        r#"<span class="m32"><i aria-hidden="true" style="--use:{steps}"></i>{}</span>"#,
        fmt::ratio(used, total),
    ))
}
