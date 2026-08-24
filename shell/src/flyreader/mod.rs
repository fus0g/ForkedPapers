pub mod library;
pub mod sync;

pub use library::*;
pub use sync::*;

pub fn get_book_cover_color(name: &str) -> (f64, f64, f64) {
    let mut hash: u32 = 0;
    for b in name.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as u32);
    }
    
    // Curated pastel palettes (R, G, B) in 0.0 .. 1.0
    let palettes = [
        (0.24, 0.44, 0.70), // Blue
        (0.18, 0.58, 0.45), // Emerald
        (0.55, 0.27, 0.68), // Purple
        (0.78, 0.38, 0.22), // Coral / Amber
        (0.68, 0.24, 0.42), // Ruby / Rose
        (0.22, 0.55, 0.65), // Cyan / Teal
        (0.40, 0.45, 0.55), // Slate
    ];
    
    let index = (hash as usize) % palettes.len();
    palettes[index]
}
