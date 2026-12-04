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

const SAMPLE_INTERVAL_MS: u32 = 250;
const SINE: [i16; 32] = [
    0, 20, 38, 56, 71, 83, 92, 98, 100, 98, 92, 83, 71, 56, 38, 20, 0, -20, -38, -56, -71, -83,
    -92, -98, -100, -98, -92, -83, -71, -56, -38, -20,
];

#[derive(Default)]
pub struct CommandReader {
    matched: usize,
}

impl CommandReader {
    pub fn push(&mut self, byte: u8) -> bool {
        const COMMAND: &[u8] = b"plotter";
        if matches!(byte, b'\r' | b'\n') {
            let start_plotting = self.matched == COMMAND.len();
            self.matched = 0;
            return start_plotting;
        }
        if COMMAND.get(self.matched) == Some(&byte) {
            self.matched += 1;
        } else {
            self.matched = COMMAND.len() + 1;
        }
        false
    }
}

pub struct Fixture {
    trace: Console,
    blink_step: usize,
    next_blink: u32,
    plotter: Option<Plotter>,
    next_sample: u32,
}

impl Fixture {
    pub fn new(now: u32) -> Self {
        Self {
            trace: Console::default(),
            blink_step: 0,
            next_blink: now,
            plotter: None,
            next_sample: now,
        }
    }

    pub fn start_plotting(&mut self, now: u32) {
        if self.plotter.is_none() {
            self.plotter = Some(Plotter {
                random: now | 0x8000_0000, // Vary with command timing and keep the seed nonzero.
                phase: 0,
                drift: 0,
                sensor: 35 * 4,
            });
            self.next_sample = now;
        }
    }

    pub fn update(&mut self, now: u32) -> (Option<bool>, Option<Frame>) {
        let mut led = None;
        if now.wrapping_sub(self.next_blink) as i32 >= 0 {
            let (on_ms, off_ms) = PULSES[self.blink_step / 2];
            let on = self.blink_step % 2 == 0;
            self.blink_step = (self.blink_step + 1) % (2 * PULSES.len());
            self.next_blink = now.wrapping_add(if on { on_ms } else { off_ms });
            led = Some(on);
        }

        let frame = if let Some(plotter) = &mut self.plotter {
            if now.wrapping_sub(self.next_sample) as i32 >= 0 {
                self.next_sample = now.wrapping_add(SAMPLE_INTERVAL_MS);
                Some(plotter.sample())
            } else {
                None
            }
        } else {
            led.map(|on| self.trace.frame(on))
        };
        (led, frame)
    }
}

struct Plotter {
    random: u32,
    phase: usize,
    drift: i16,
    sensor: i16,
}

impl Plotter {
    fn sample(&mut self) -> Frame {
        // Xorshift32 keeps the fixture independent of hardware entropy and floating point.
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        let slow_noise = i16::from(self.random as u8) % 17 - 8;
        let fast_noise = i16::from((self.random >> 8) as u8) % 121 - 60;
        // A mean-reverting drift and a faster low-pass filtered sensor, in quarter units.
        self.drift = (31 * self.drift / 32 + 4 * slow_noise).clamp(-320, 320);
        self.sensor = (3 * self.sensor + 4 * (35 + fast_noise)) / 4;

        let mut packet = Frame::EMPTY;
        packet.append(b"sin:");
        packet.signed(SINE[self.phase]);
        packet.append(b" cos:");
        packet.signed(SINE[(self.phase + SINE.len() / 4) % SINE.len()]);
        packet.append(b" drift:");
        packet.signed(self.drift / 4);
        packet.append(b" sensor:");
        packet.signed(self.sensor / 4);
        packet.append(b"\r\n");
        self.phase = (self.phase + 1) % SINE.len();
        packet
    }
}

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

    fn signed(&mut self, number: i16) {
        if number < 0 {
            self.append(b"-");
        }
        self.decimal(u32::from(number.unsigned_abs()));
    }

    fn decimal(&mut self, mut number: u32) {
        let mut digits = [0; 10];
        let mut start = digits.len();
        loop {
            start -= 1;
            digits[start] = b'0' + (number % 10) as u8;
            number /= 10;
            if number == 0 {
                break;
            }
        }
        self.append(&digits[start..]);
    }
}

// UARTs can finish a frame in the background while the next one is queued.
#[derive(Default)]
#[allow(dead_code, reason = "USB-only and FIFO consoles send entire packets")]
pub struct UartOutput {
    pending: Option<Frame>,
    active: Option<Frame>,
    offset: usize,
}

#[allow(dead_code, reason = "USB-only and FIFO consoles send entire packets")]
impl UartOutput {
    pub fn queue(&mut self, frame: Frame) {
        self.pending = Some(frame);
    }

    pub fn poll(&mut self, write: impl FnOnce(u8) -> bool) {
        if self.active.is_none() {
            self.active = self.pending.take();
            self.offset = 0;
        }
        if let Some(frame) = &self.active
            && write(frame.as_bytes()[self.offset])
        {
            self.offset += 1;
            if self.offset == frame.as_bytes().len() {
                self.active = None;
            }
        }
    }
}

#[derive(Default)]
struct Console {
    next_line: u32,
    sequence: u32,
    started: bool,
}

impl Console {
    fn prefix(&mut self, packet: &mut Frame) {
        packet.append(b"[");
        packet.decimal(self.next_line);
        packet.append(b"] ");
        self.next_line = self.next_line.wrapping_add(1);
    }

    fn frame(&mut self, on: bool) -> Frame {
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
    fn plotter_command_requires_a_complete_line() {
        let mut reader = CommandReader::default();
        for &byte in b"xplotter\r\nplotterx\nplot" {
            assert!(!reader.push(byte));
        }
        for &byte in b"ter" {
            assert!(!reader.push(byte));
        }
        assert!(reader.push(b'\r'));
        assert!(!reader.push(b'\n'));
        for &byte in b"plotter" {
            assert!(!reader.push(byte));
        }
        assert!(reader.push(b'\n'));
    }

    #[test]
    fn plotter_samples_every_250_ms_across_wrap_without_changing_blink_timing() {
        let start = u32::MAX - 100;
        let mut fixture = Fixture::new(start);
        assert_eq!(fixture.update(start).0, Some(true));

        fixture.start_plotting(start);
        let (led, sample) = fixture.update(start);
        assert_eq!(led, None);
        assert!(sample.unwrap().as_bytes().starts_with(b"sin:0 cos:100 "));

        let (led, sample) = fixture.update(start.wrapping_add(150));
        assert_eq!(led, Some(false));
        assert!(sample.is_none());

        fixture.start_plotting(start.wrapping_add(200));
        assert!(fixture.update(start.wrapping_add(249)).1.is_none());
        let (led, sample) = fixture.update(start.wrapping_add(250));
        assert_eq!(led, None);
        assert!(sample.unwrap().as_bytes().starts_with(b"sin:20 cos:98 "));
        let (led, sample) = fixture.update(start.wrapping_add(350));
        assert_eq!(led, Some(true));
        assert!(sample.is_none());
    }

    #[test]
    fn plotter_emits_four_named_channels_with_distinct_curves() {
        let mut fixture = Fixture::new(0);
        fixture.start_plotting(0);
        let mut previous = [0; 4];
        let mut drift_changes = 0;
        let mut sensor_changes = 0;
        for phase in 0..=32 {
            let (_, frame) = fixture.update(phase * SAMPLE_INTERVAL_MS);
            let frame = frame.unwrap();
            let line = core::str::from_utf8(frame.as_bytes()).unwrap();
            let mut fields = line.strip_suffix("\r\n").unwrap().split(' ');
            let values = ["sin:", "cos:", "drift:", "sensor:"].map(|label| {
                fields
                    .next()
                    .unwrap()
                    .strip_prefix(label)
                    .unwrap()
                    .parse::<i16>()
                    .unwrap()
            });
            assert!(fields.next().is_none());
            match phase {
                0 | 32 => assert_eq!(values[..2], [0, 100]),
                8 => assert_eq!(values[..2], [100, 0]),
                16 => assert_eq!(values[..2], [0, -100]),
                24 => assert_eq!(values[..2], [-100, 0]),
                _ => {}
            }
            if phase > 0 {
                let drift_step = (values[2] - previous[2]).abs();
                let sensor_step = (values[3] - previous[3]).abs();
                assert!(drift_step <= 11);
                assert!(sensor_step <= 31);
                drift_changes += usize::from(drift_step != 0);
                sensor_changes += usize::from(sensor_step != 0);
            }
            previous = values;
        }
        assert!(drift_changes > 16 && sensor_changes > 16);
    }

    #[test]
    fn uart_finishes_the_current_frame_before_starting_the_next() {
        let mut console = Console::default();
        let first = console.frame(true);
        let next = console.frame(false);
        let mut output = UartOutput::default();
        let mut bytes = std::vec::Vec::new();
        output.queue(first);
        output.poll(|byte| {
            bytes.push(byte);
            true
        });
        output.queue(next);
        output.poll(|_| false);
        for _ in 0..first.length + next.length {
            output.poll(|byte| {
                bytes.push(byte);
                true
            });
        }
        assert_eq!(bytes, [first.as_bytes(), next.as_bytes()].concat());
    }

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
