//! Records of real devices, for tests here and in programs.

use crate::dock;

fn bytes(hex: &str) -> Vec<u8> {
    let digit = |c: u8| char::from(c).to_digit(16).expect("a hex digit") as u8;
    let pairs = hex.as_bytes().chunks(2);
    pairs.map(|p| digit(p[0]) << 4 | digit(p[1])).collect()
}

/// Settings of profile 1, read from a real 1e7d:2cb2.
pub fn air_settings() -> Vec<u8> {
    bytes(
        "064e0400001f0190012003b0044006800c90012003b0044006800c0000030106ff05ff0001ff00ff0002fff6ff3903fff6ff3904fff6ff3905fff6ff3906fff6ff3907000000000164f6ff39871b",
    )
}

/// Settings of profile 3, read from a real 1e7d:2dd2.
pub fn ultra_settings() -> Vec<u8> {
    bytes(
        "063f0206061f0208001000180020004000080010001800200040000000030306ff0f0000ffff0000ffffff00ff3201ffff000088000000000000000000610b",
    )
}

/// The factory setting of the dock, from the protocol notes.
pub fn dock_lights() -> Vec<u8> {
    let mut data = vec![2, 0];
    for rgb in [[255, 0, 0], [125, 0, 0], [255, 255, 0], [0, 125, 255]] {
        data.extend([9, 18, 255, 0, rgb[0], rgb[1], rgb[2], 0]);
    }
    data.resize(dock::LEN, 0);
    data
}
