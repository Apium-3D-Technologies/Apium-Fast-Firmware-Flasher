#[allow(dead_code, reason = "Native USB CDC has no hardware baud rate")]
pub const BAUD: u32 = 38_400;

// Each pair gives the LED on-time and the following off-time, in milliseconds.
pub const PULSES: [(u32, u32); 6] = [
    (150, 200),
    (150, 200),
    (150, 600),
    (600, 200),
    (600, 200),
    (600, 1_000),
];

pub fn message(on: bool) -> &'static [u8] {
    if on { b"LED ON\r\n" } else { b"LED OFF\r\n" }
}
