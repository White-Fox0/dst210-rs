//! Codes `assets/logo.png` (320x240 RGB) for the boot logo: runs of one colour
//! as [count - 1, colour low byte, colour high byte], colour in 5-6-5.

fn main() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/logo.png");
    println!("cargo:rerun-if-changed={}", path.display());
    let decoder = png::Decoder::new(std::fs::File::open(&path).expect("assets/logo.png"));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert!(
        (info.width, info.height, info.color_type, info.bit_depth) == (320, 240, png::ColorType::Rgb, png::BitDepth::Eight),
        "assets/logo.png must be 320x240 8-bit RGB"
    );
    let to5 = |v: u8| (v as u16 * 31 + 127) / 255;
    let to6 = |v: u8| (v as u16 * 63 + 127) / 255;
    let colours: Vec<u16> = buf[..info.buffer_size()]
        .chunks_exact(3)
        .map(|p| to5(p[0]) << 11 | to6(p[1]) << 5 | to5(p[2]))
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < colours.len() {
        let mut n = 1;
        while i + n < colours.len() && colours[i + n] == colours[i] && n < 256 {
            n += 1;
        }
        out.push((n - 1) as u8);
        out.extend_from_slice(&colours[i].to_le_bytes());
        i += n;
    }
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("logo.rle"), out).unwrap();
}
