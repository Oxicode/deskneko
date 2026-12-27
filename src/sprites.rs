//! Cat sprites: the GIF is a static 1024x512 spritesheet (8x4 grid of
//! 32x32 cells, drawn `DETAIL` times larger so they scale down smoothly).
//!
//! The GIFs are embedded in the binary via `include_bytes!`, so the executable
//! runs on its own, with no asset folder beside it.

use std::io::Cursor;

/// Side of each cell, in px at 100% scale.
pub const CELL: u32 = 32;
/// Sheet pixels per px of the cell.
const DETAIL: u32 = 4;
/// Side of each cell in the sheet.
const SHEET_CELL: u32 = CELL * DETAIL;
/// Grid columns / rows.
pub const COLS: u32 = 8;
pub const ROWS: u32 = 4;

/// Cell coordinate in the sheet: (column, row).
pub type Cell = (u8, u8);

/// Embedded skins: (id, display name in the menu).
pub const SKINS: [(&str, &str); 6] = [
    ("classic", "Classic"),
    ("dog", "Dog"),
    ("tora", "Tora"),
    ("maia", "Maia"),
    ("vaporwave", "Vaporwave"),
    ("pink", "Pink"),
];

pub fn skin_bytes(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "classic" => include_bytes!("../assets/deskneko-classic.gif"),
        "dog" => include_bytes!("../assets/deskneko-dog.gif"),
        "tora" => include_bytes!("../assets/deskneko-tora.gif"),
        "maia" => include_bytes!("../assets/deskneko-maia.gif"),
        "vaporwave" => include_bytes!("../assets/deskneko-vaporwave.gif"),
        "pink" => include_bytes!("../assets/deskneko-pink.gif"),
        _ => return None,
    })
}

pub fn is_skin(id: &str) -> bool {
    SKINS.iter().any(|(s, _)| *s == id)
}

/// Spritesheet animations (coordinates in 32x32 cells).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Anim {
    Idle,
    Alert,
    ScratchSelf,
    ScratchWallN,
    ScratchWallS,
    ScratchWallE,
    ScratchWallW,
    Tired,
    Sleeping,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    NW,
}

use Anim::*;

impl Anim {
    pub fn cells(self) -> &'static [Cell] {
        match self {
            Idle => &[(3, 3)],
            Alert => &[(7, 3)],
            ScratchSelf => &[(5, 0), (6, 0), (7, 0)],
            ScratchWallN => &[(0, 0), (0, 1)],
            ScratchWallS => &[(7, 1), (6, 2)],
            ScratchWallE => &[(2, 2), (2, 3)],
            ScratchWallW => &[(4, 0), (4, 1)],
            Tired => &[(3, 2)],
            Sleeping => &[(2, 0), (2, 1)],
            N => &[(1, 2), (1, 3)],
            NE => &[(0, 2), (0, 3)],
            E => &[(3, 0), (3, 1)],
            SE => &[(5, 1), (5, 2)],
            S => &[(6, 3), (7, 2)],
            SW => &[(5, 3), (6, 1)],
            W => &[(4, 2), (4, 3)],
            NW => &[(1, 0), (1, 1)],
        }
    }

    pub fn cell(self, frame: u32) -> Cell {
        let cells = self.cells();
        cells[(frame as usize) % cells.len()]
    }
}

/// Mouse sheet: 3 frames per row, running left (row 0) and right (row 1).
pub const MOUSE_FRAMES: u32 = 3;

/// Decoded spritesheet (frame 0 of the GIF, straight alpha RGBA).
pub struct Sheet {
    width: u32,
    rgba: Vec<u8>,
}

impl Sheet {
    pub fn load(skin: &str) -> Result<Sheet, String> {
        let bytes = skin_bytes(skin).ok_or_else(|| format!("unknown skin: {skin}"))?;
        Sheet::decode(skin, bytes, COLS, ROWS)
    }

    pub fn load_mouse() -> Result<Sheet, String> {
        let bytes = include_bytes!("../assets/mouse.gif");
        Sheet::decode("mouse", bytes, MOUSE_FRAMES, 2)
    }

    fn decode(skin: &str, bytes: &[u8], cols: u32, rows: u32) -> Result<Sheet, String> {
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = opts
            .read_info(Cursor::new(bytes))
            .map_err(|e| format!("invalid GIF ({skin}): {e}"))?;

        let frame = decoder
            .read_next_frame()
            .map_err(|e| format!("failed to decode GIF ({skin}): {e}"))?
            .ok_or_else(|| format!("GIF has no frames ({skin})"))?;

        let (width, height) = (frame.width as u32, frame.height as u32);
        if width < SHEET_CELL * cols || height < SHEET_CELL * rows {
            return Err(format!(
                "spritesheet {skin} is {width}x{height}, expected at least {}x{}",
                SHEET_CELL * cols,
                SHEET_CELL * rows
            ));
        }

        Ok(Sheet {
            width,
            rgba: frame.buffer[..].to_vec(),
        })
    }

    /// Cell with straight alpha in RGBA, at 100% scale. Used to build the tray
    /// icon (32bpp icons expect non-premultiplied alpha).
    pub fn cell_rgba(&self, cell: Cell) -> Vec<u8> {
        let mut out = vec![0u8; (CELL * CELL * 4) as usize];
        self.blit(cell, 1.0, &mut out);
        for p in out.as_chunks_mut::<4>().0 {
            let a = p[3] as u32;
            let straight = |c: u8| (c as u32 * 255).checked_div(a).unwrap_or(0) as u8;
            *p = [straight(p[2]), straight(p[1]), straight(p[0]), p[3]];
        }
        out
    }

    /// Writes the given cell into `out`, scaled by `scale` and converted to
    /// **premultiplied BGRA** — the format `UpdateLayeredWindow` requires with
    /// `AC_SRC_ALPHA`. Each pixel is the average of the sheet area it covers,
    /// which keeps lines even at scales like 150%.
    ///
    /// `out` must have exactly `(CELL*scale)^2 * 4` bytes.
    pub fn blit(&self, cell: Cell, scale: f64, out: &mut [u8]) {
        let side = (CELL as f64 * scale).round().max(1.0) as usize;
        debug_assert_eq!(out.len(), side * side * 4);

        let base_x = cell.0 as usize * SHEET_CELL as usize;
        let base_y = cell.1 as usize * SHEET_CELL as usize;
        let spans: Vec<_> = (0..side).map(|i| covered(i, side)).collect();

        for (row, ys) in out.chunks_exact_mut(side * 4).zip(&spans) {
            for (d, xs) in row.as_chunks_mut::<4>().0.iter_mut().zip(&spans) {
                let mut sum = [0f32; 4];
                for &(y, wy) in ys {
                    let line = (base_y + y) * self.width as usize + base_x;
                    for &(x, wx) in xs {
                        let s = &self.rgba[(line + x) * 4..][..4];
                        let a = wy * wx * s[3] as f32;
                        sum[0] += a * s[2] as f32 / 255.0;
                        sum[1] += a * s[1] as f32 / 255.0;
                        sum[2] += a * s[0] as f32 / 255.0;
                        sum[3] += a;
                    }
                }
                *d = sum.map(|v| v.round() as u8);
            }
        }
    }
}

/// Sheet pixels under pixel `i` of `side`, each with its share of it.
fn covered(i: usize, side: usize) -> Vec<(usize, f32)> {
    let size = SHEET_CELL as usize;
    // In units of 1/side of a sheet pixel, so nothing is rounded.
    let (from, to) = (i * size, (i + 1) * size);
    (from / side..to.div_ceil(side))
        .map(|p| {
            let part = to.min((p + 1) * side) - from.max(p * side);
            (p, part as f32 / size as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_skins_decode() {
        for (id, _) in SKINS {
            let sheet = Sheet::load(id).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(sheet.width, SHEET_CELL * COLS, "{id}");
            assert_eq!(
                sheet.rgba.len() as u32,
                sheet.width * SHEET_CELL * ROWS * 4,
                "{id}"
            );
        }
    }

    #[test]
    fn all_cells_fit_the_grid() {
        for anim in [
            Idle,
            Alert,
            ScratchSelf,
            ScratchWallN,
            ScratchWallS,
            ScratchWallE,
            ScratchWallW,
            Tired,
            Sleeping,
            N,
            NE,
            E,
            SE,
            S,
            SW,
            W,
            NW,
        ] {
            for (col, row) in anim.cells() {
                assert!(*col < COLS as u8, "{anim:?} column {col}");
                assert!(*row < ROWS as u8, "{anim:?} row {row}");
            }
        }
    }

    #[test]
    fn blit_produces_premultiplied_bgra_at_the_right_size() {
        let sheet = Sheet::load("classic").unwrap();
        let side = 32usize;
        let mut out = vec![0u8; side * side * 4];
        sheet.blit(Idle.cells()[0], 1.0, &mut out);

        // The cat sits in the center of the cell; the corners must be transparent.
        assert_eq!(&out[0..4], &[0, 0, 0, 0], "top-left corner");
        assert!(
            out.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
            "there should be a visible pixel"
        );
        // Premultiplied: channel never greater than alpha.
        for p in out.as_chunks::<4>().0 {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
        }
    }

    #[test]
    fn blit_2x_scale_doubles_the_size() {
        let sheet = Sheet::load("classic").unwrap();
        let side = 64usize;
        let mut out = vec![0u8; side * side * 4];
        sheet.blit(Alert.cells()[0], 2.0, &mut out);
        assert!(out.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    }

    #[test]
    fn every_pixel_is_fully_covered_at_any_size() {
        for side in [1, 16, 32, 40, 48, 56, 64, 97, 128, 200] {
            for i in 0..side {
                let spans = covered(i, side);
                let total: f32 = spans.iter().map(|s| s.1).sum();
                assert!((total - 1.0).abs() < 1e-4, "{i} of {side}: {total}");
                assert!(spans.iter().all(|s| s.0 < SHEET_CELL as usize));
            }
        }
    }

    #[test]
    fn cell_rgba_comes_out_cell_sized_with_alpha() {
        let sheet = Sheet::load("classic").unwrap();
        let cell = sheet.cell_rgba(Idle.cells()[0]);
        assert_eq!(cell.len(), (CELL * CELL * 4) as usize);
        assert!(
            cell.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
            "the icon would come out empty"
        );
        // Straight alpha: some visible pixel has RGB != 0.
        assert!(cell
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] > 0 && (p[0] > 0 || p[1] > 0 || p[2] > 0)));
    }
}
