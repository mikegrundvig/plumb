//! Pictures for whoever cannot open KiCad: an agent judging a board it has
//! just made, and the person it shows them to. The board's are kicad-cli's
//! own renders; a schematic kicad-cli plots only as SVG, so that is drawn
//! here into a PNG (its text is plotted as outlines: no fonts are needed).

use std::path::{Path, PathBuf};
use std::process::Command;

/// The long side of a schematic's picture, pixels.
const LONG: f32 = 1600.0;
/// White round what is drawn, as a share of its long side.
const MARGIN: f32 = 0.03;

/// The board from one side, as kicad-cli renders it.
pub fn board(kicad_cli: &Path, board: &Path, side: &str, png: &Path) -> bool {
    let made = Command::new(kicad_cli).args(["pcb", "render", "--side", side, "--width", "1600", "--height", "1000", "--output"]).arg(png).arg(board).output().map(|o| o.status.success()).unwrap_or(false);
    made && png.exists()
}

/// The schematic's first sheet as a PNG at `png`: plotted by kicad-cli into
/// `work`, cut to what is drawn, on white.
pub fn schematic(kicad_cli: &Path, sch: &Path, png: &Path, work: &Path) -> Result<(), String> {
    let folder = work.join("schematic-svg");
    std::fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let out = Command::new(kicad_cli).args(["sch", "export", "svg", "--exclude-drawing-sheet", "--no-background-color", "--output"]).arg(&folder).arg(sch).output().map_err(|e| format!("cannot run kicad-cli: {e}"))?;
    let svg: PathBuf = folder.join(sch.with_extension("svg").file_name().unwrap_or_default());
    if !out.status.success() || !svg.exists() {
        return Err(format!("kicad-cli did not plot the schematic: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("")));
    }
    let data = std::fs::read(&svg).map_err(|e| format!("cannot read {}: {e}", svg.display()))?;
    draw(&data, png)
}

/// An SVG drawn into a PNG: what is drawn and a margin, the long side `LONG` pixels.
pub fn draw(svg: &[u8], png: &Path) -> Result<(), String> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).map_err(|e| format!("the plot could not be read: {e}"))?;
    let drawn = tree.root().abs_stroke_bounding_box().filter(|r| r.width() > 0.0 && r.height() > 0.0).ok_or("the plot has nothing drawn")?;
    let (w, h) = (drawn.width(), drawn.height());
    let margin = w.max(h) * MARGIN;
    let scale = LONG / (w.max(h) + 2.0 * margin);
    let (px, py) = (((w + 2.0 * margin) * scale).ceil() as u32, ((h + 2.0 * margin) * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(px.max(1), py.max(1)).ok_or("no room for the picture")?;
    pixmap.fill(tiny_skia::Color::WHITE);
    let place = tiny_skia::Transform::from_translate(margin - drawn.x(), margin - drawn.y()).post_scale(scale, scale);
    resvg::render(&tree, place, &mut pixmap.as_mut());
    pixmap.save_png(png).map_err(|e| format!("cannot write {}: {e}", png.display()))
}
