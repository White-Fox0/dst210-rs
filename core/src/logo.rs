//! The boot logo: a white fox asleep on a crescent moon (`assets/logo.png`,
//! 320x240), run-length coded by `build.rs`.

/// Runs of one colour: [count - 1, colour low byte, colour high byte].
static RLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rle"));

/// The logo's pixels (5-6-5), row by row from the top left.
pub fn pixels() -> impl Iterator<Item = u16> {
    RLE.chunks_exact(3)
        .flat_map(|c| core::iter::repeat(u16::from_le_bytes([c[1], c[2]])).take(c[0] as usize + 1))
}

#[cfg(test)]
mod tests {
    #[test]
    fn fills_the_screen() {
        assert_eq!(super::pixels().count(), 320 * 240);
        assert!(super::RLE.len() < 64 * 1024);
    }
}
