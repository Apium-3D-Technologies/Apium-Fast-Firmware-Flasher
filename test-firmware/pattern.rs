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

// Owned packets also work with the asynchronous USB console without retaining
// references into the blink task's stack.
#[derive(Clone, Copy)]
pub struct Frame {
    bytes: [u8; 64],
    length: usize,
}

impl Frame {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

pub fn frame(on: bool, sequence: u32) -> Frame {
    let mut packet = Frame {
        bytes: [0; 64],
        length: 0,
    };
    for bytes in [
        if sequence == 0 {
            &b"FFF START\r\n"[..]
        } else {
            &[]
        },
        message(on),
        b"FFF STATUS seq=",
    ] {
        let end = packet.length + bytes.len();
        packet.bytes[packet.length..end].copy_from_slice(bytes);
        packet.length = end;
    }
    for shift in (0..8).rev() {
        packet.bytes[packet.length] =
            b"0123456789ABCDEF"[((sequence >> (shift * 4)) & 15) as usize];
        packet.length += 1;
    }
    packet.bytes[packet.length..packet.length + 2].copy_from_slice(b"\r\n");
    packet.length += 2;
    packet
}
