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

// Owned packets also work with the asynchronous USB console without retaining
// references into the blink task's stack.
#[derive(Clone, Copy)]
pub struct Frame {
    bytes: [u8; 64],
    length: usize,
}

impl Frame {
    pub const EMPTY: Self = Self {
        bytes: [0; 64],
        length: 0,
    };

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    fn append(&mut self, bytes: &[u8]) {
        let end = self.length + bytes.len();
        self.bytes[self.length..end].copy_from_slice(bytes);
        self.length = end;
    }
}

#[derive(Default)]
pub struct Console {
    next_line: u32,
    sequence: u32,
    started: bool,
}

impl Console {
    fn prefix(&mut self, packet: &mut Frame) {
        let mut digits = [0; 10];
        let mut start = digits.len();
        let mut number = self.next_line;
        loop {
            start -= 1;
            digits[start] = b'0' + (number % 10) as u8;
            number /= 10;
            if number == 0 {
                break;
            }
        }
        packet.append(b"[");
        packet.append(&digits[start..]);
        packet.append(b"] ");
        self.next_line = self.next_line.wrapping_add(1);
    }

    pub fn frame(&mut self, on: bool) -> Frame {
        let mut packet = Frame::EMPTY;
        if !self.started {
            self.prefix(&mut packet);
            packet.append(b"FFF START\r\n");
            self.started = true;
        }
        self.prefix(&mut packet);
        packet.append(if on { b"LED ON\r\n" } else { b"LED OFF\r\n" });
        self.prefix(&mut packet);
        packet.append(b"FFF STATUS seq=");
        let mut sequence = [0; 8];
        for (index, digit) in sequence.iter_mut().rev().enumerate() {
            *digit = b"0123456789ABCDEF"[((self.sequence >> (index * 4)) & 15) as usize];
        }
        packet.append(&sequence);
        packet.append(b"\r\n");
        self.sequence = self.sequence.wrapping_add(1);
        packet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_every_line_from_boot_and_keeps_the_status_sequence() {
        let mut console = Console::default();
        assert_eq!(
            console.frame(true).as_bytes(),
            b"[0] FFF START\r\n[1] LED ON\r\n[2] FFF STATUS seq=00000000\r\n"
        );
        assert_eq!(
            console.frame(false).as_bytes(),
            b"[3] LED OFF\r\n[4] FFF STATUS seq=00000001\r\n"
        );
    }

    #[test]
    fn maximum_width_fits_the_usb_packet_and_wrap_does_not_repeat_boot() {
        let mut console = Console {
            next_line: u32::MAX - 1,
            sequence: u32::MAX,
            started: true,
        };
        assert_eq!(
            console.frame(false).as_bytes(),
            b"[4294967294] LED OFF\r\n[4294967295] FFF STATUS seq=FFFFFFFF\r\n"
        );
        assert_eq!(
            console.frame(true).as_bytes(),
            b"[0] LED ON\r\n[1] FFF STATUS seq=00000000\r\n"
        );
    }
}
