use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::flash::{Cancel, Progress, Stage};

pub(super) trait Link {
    fn write(&mut self, data: &[u8]) -> Result<()>;
    fn read(&mut self, data: &mut [u8], timeout: Duration) -> Result<usize>;
}

const CONNECT: u8 = 0x11;
const SEND_BLOCK: u8 = 0x12;
const SEND_EOF: u8 = 0x13;
const REQUEST_BLOCK: u8 = 0x14;
const COMPLETE: u8 = 0x15;
const GET_CANBUS_ID: u8 = 0x16;
const HEADER: [u8; 2] = [1, 0x88];
const TRAILER: [u8; 2] = [0x99, 3];
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, Serialize)]
pub(super) struct Identity {
    pub version: [u8; 3],
    pub build: Option<String>,
    pub mcu: String,
    pub start: u32,
    pub block_size: usize,
}

pub(super) struct Session<L> {
    link: L,
    pending: Vec<u8>,
}

impl<L: Link> Session<L> {
    pub fn new(link: L) -> Self {
        Self {
            link,
            pending: Vec::new(),
        }
    }

    pub fn connect(&mut self) -> Result<Identity> {
        let data = self.command(CONNECT, &[], RESPONSE_TIMEOUT, true)?;
        ensure!(data.len() > 12, "Invalid Katapult CONNECT response");
        let version = [data[2], data[1], data[0]];
        ensure!(
            version[0] == 1,
            "Unsupported Katapult protocol {}.{}.{}",
            version[0],
            version[1],
            version[2]
        );
        let start = word(&data[4..])?;
        let block_size = word(&data[8..])? as usize;
        ensure!(
            matches!(block_size, 64 | 128 | 256 | 512),
            "Invalid Katapult block size {block_size}"
        );
        let mut fields = data[12..].split(|&byte| byte == 0);
        let mcu = std::str::from_utf8(fields.next().context("Missing Katapult MCU")?)?;
        ensure!(
            !mcu.is_empty()
                && mcu
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "Invalid Katapult MCU identifier"
        );
        let build = fields
            .find(|field| !field.is_empty())
            .map(|field| String::from_utf8_lossy(field).into_owned());
        Ok(Identity {
            version,
            build,
            mcu: mcu.to_owned(),
            start,
            block_size,
        })
    }

    pub fn verify_uuid(&mut self, uuid: [u8; 6]) -> Result<()> {
        let received = self.command(GET_CANBUS_ID, &[], RESPONSE_TIMEOUT, true)?;
        ensure!(
            received.get(..6) == Some(uuid.as_slice()),
            "Katapult UUID does not match the selected device"
        );
        Ok(())
    }

    pub fn program(
        &mut self,
        identity: &Identity,
        image: &[u8],
        cancel: &Cancel,
        writing: &mut bool,
        progress: &mut impl FnMut(Progress),
    ) -> Result<()> {
        ensure!(!cancel.requested(), "Cancelled before writing Klipper");
        let block_size = identity.block_size;
        let count = image.len().div_ceil(block_size);
        let mut block = vec![0xff; 4 + block_size];
        for (index, bytes) in image.chunks(block_size).enumerate() {
            let address = identity.start + (index * block_size) as u32;
            block[..4].copy_from_slice(&address.to_le_bytes());
            block[4..].fill(0xff);
            block[4..4 + bytes.len()].copy_from_slice(bytes);
            if index == 0 {
                ensure!(!cancel.requested(), "Cancelled before writing Klipper");
                *writing = true;
            }
            emit(
                progress,
                Stage::Writing,
                "Writing Klipper",
                Some(0.5 * index as f64 / count as f64),
            );
            // STM32 Katapult accepts exact repeats of the current block.
            let response = self
                .command(SEND_BLOCK, &block, WRITE_TIMEOUT, true)
                .with_context(|| format!("Writing Klipper at 0x{address:08x}"))?;
            ensure!(
                response.len() == 4 && word(&response)? == address,
                "Katapult acknowledged a different write address than 0x{address:08x}"
            );
        }
        let eof = self.command(SEND_EOF, &[], WRITE_TIMEOUT, false)?;
        ensure!(
            eof.len() == 4,
            "Katapult did not finish writing the application"
        );
        for (index, bytes) in image.chunks(block_size).enumerate() {
            let address = identity.start + (index * block_size) as u32;
            emit(
                progress,
                Stage::Verifying,
                "Reading back Klipper",
                Some(0.5 + 0.5 * index as f64 / count as f64),
            );
            let read = self.command(
                REQUEST_BLOCK,
                &address.to_le_bytes(),
                RESPONSE_TIMEOUT,
                true,
            )?;
            ensure!(
                read.len() == block_size + 4 && word(&read)? == address,
                "Katapult returned an invalid readback block for 0x{address:08x}"
            );
            ensure!(
                read[4..].starts_with(bytes) && read[4 + bytes.len()..].iter().all(|&b| b == 0xff),
                "Klipper readback differs at block 0x{address:08x}. Keep the board in Katapult and retry the same target"
            );
        }
        emit(progress, Stage::Verifying, "Klipper verified", Some(1.0));
        Ok(())
    }

    pub fn restart(&mut self) -> Result<()> {
        self.command(COMPLETE, &[], RESPONSE_TIMEOUT, false)?;
        Ok(())
    }

    fn command(
        &mut self,
        code: u8,
        data: &[u8],
        timeout: Duration,
        retry_read: bool,
    ) -> Result<Vec<u8>> {
        let request = encode(code, data);
        let attempts = if retry_read { 3 } else { 1 };
        for _ in 0..attempts {
            self.link.write(&request)?;
            let deadline = Instant::now() + timeout;
            let mut chunk = [0; 1024];
            while Instant::now() < deadline {
                while let Some((ack, payload)) = decode(&mut self.pending) {
                    if ack == 0xa0 && payload.get(..4) == Some(&u32::from(code).to_le_bytes()) {
                        return Ok(payload[4..].to_vec());
                    }
                    if ack == 0xf2 {
                        bail!("Katapult rejected command 0x{code:02x}");
                    }
                }
                let size = self.link.read(
                    &mut chunk,
                    deadline.saturating_duration_since(Instant::now()),
                )?;
                self.pending.extend_from_slice(&chunk[..size]);
            }
            self.pending.clear();
        }
        bail!("Katapult did not acknowledge command 0x{code:02x}")
    }
}

fn word(data: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.get(..4)
            .context("Truncated Katapult response")?
            .try_into()?,
    ))
}

fn crc(data: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &byte in data {
        let byte = u16::from(byte) ^ (crc & 0xff);
        let byte = byte ^ ((byte << 4) & 0xff);
        crc = ((byte << 8) | (crc >> 8)) ^ (byte >> 4) ^ (byte << 3);
    }
    crc
}

fn encode(code: u8, data: &[u8]) -> Vec<u8> {
    let mut frame = HEADER.to_vec();
    frame.extend_from_slice(&[code, (data.len() / 4) as u8]);
    frame.extend_from_slice(data);
    frame.extend_from_slice(&crc(&frame[2..]).to_le_bytes());
    frame.extend_from_slice(&TRAILER);
    frame
}

fn decode(buffer: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    loop {
        let Some(start) = buffer.windows(2).position(|pair| pair == HEADER) else {
            let keep = usize::from(buffer.last() == Some(&HEADER[0]));
            buffer.drain(..buffer.len() - keep);
            return None;
        };
        buffer.drain(..start);
        let size = usize::from(*buffer.get(3)?) * 4 + 8;
        let frame = buffer.get(..size)?;
        let checksum = u16::from_le_bytes([frame[size - 4], frame[size - 3]]);
        if frame[size - 2..] == TRAILER && crc(&frame[2..size - 4]) == checksum {
            let response = (frame[2], frame[4..size - 4].to_vec());
            buffer.drain(..size);
            return Some(response);
        }
        buffer.drain(..1);
    }
}

pub(super) fn emit(
    progress: &mut impl FnMut(Progress),
    stage: Stage,
    message: impl Into<String>,
    fraction: Option<f64>,
) {
    progress(Progress {
        stage,
        message: message.into(),
        fraction,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mock {
        response: Vec<u8>,
        corrupt_read: bool,
        commands: Vec<u8>,
        block: Vec<u8>,
    }

    impl Link for &mut Mock {
        fn write(&mut self, data: &[u8]) -> Result<()> {
            let (code, payload) = decode(&mut data.to_vec()).unwrap();
            self.commands.push(code);
            let mut reply = u32::from(code).to_le_bytes().to_vec();
            match code {
                CONNECT => {
                    reply.extend_from_slice(&[0, 1, 1, 0, 0, 0x20, 0, 8, 64, 0, 0, 0]);
                    reply.extend_from_slice(b"stm32g0b1xx");
                    reply.extend_from_slice(b"\0\0\0\0\0katapult-fixture");
                }
                SEND_BLOCK => {
                    self.block = payload;
                    reply.extend_from_slice(&self.block[..4]);
                }
                SEND_EOF => reply.extend_from_slice(&0u32.to_le_bytes()),
                GET_CANBUS_ID => reply.extend_from_slice(&[1, 2, 3, 4, 5, 6, 0, 0]),
                REQUEST_BLOCK => {
                    reply.extend_from_slice(&self.block);
                    if self.corrupt_read {
                        reply[8] ^= 1;
                    }
                }
                _ => {}
            }
            reply.resize(reply.len().next_multiple_of(4), 0);
            self.response = encode(0xa0, &reply);
            Ok(())
        }

        fn read(&mut self, data: &mut [u8], _: Duration) -> Result<usize> {
            let size = self.response.len().min(7).min(data.len());
            data[..size].copy_from_slice(&self.response[..size]);
            self.response.drain(..size);
            Ok(size)
        }
    }

    #[test]
    fn verifies_padded_blocks_before_restarting() -> Result<()> {
        for corrupt_read in [false, true] {
            let mut mock = Mock {
                response: vec![],
                corrupt_read,
                commands: vec![],
                block: vec![],
            };
            let mut session = Session::new(&mut mock);
            let info = session.connect()?;
            assert_eq!(info.build.as_deref(), Some("katapult-fixture"));
            let mut writing = false;
            let mut fractions = Vec::new();
            let result = session.program(
                &info,
                &[1, 2, 3],
                &Cancel::default(),
                &mut writing,
                &mut |p| fractions.push(p.fraction.unwrap()),
            );
            assert!(fractions.starts_with(&[0.0, 0.5]));
            assert_eq!(fractions.last() == Some(&1.0), !corrupt_read);
            assert!(writing);
            if result.is_ok() {
                session.restart()?;
            }
            assert_eq!(mock.commands.contains(&COMPLETE), !corrupt_read);
            assert_eq!(mock.block[7..], [0xff; 61]);
        }
        Ok(())
    }

    #[test]
    fn decoder_recovers_after_bad_crc_and_keeps_split_sync() {
        let valid = encode(0xa0, &[CONNECT, 0, 0, 0]);
        let mut buffer = encode(0xa0, &[CONNECT, 0, 0, 0]);
        buffer[5] ^= 1;
        buffer.push(HEADER[0]);
        assert!(decode(&mut buffer).is_none());
        assert_eq!(buffer, [HEADER[0]]);
        buffer.extend_from_slice(&valid[1..]);
        assert_eq!(decode(&mut buffer), Some((0xa0, vec![CONNECT, 0, 0, 0])));
    }

    #[test]
    fn crc_matches_the_published_nack() {
        assert_eq!(encode(0xf1, &[]), [1, 0x88, 0xf1, 0, 0x68, 0x95, 0x99, 3]);
    }

    #[test]
    fn uuid_from_the_bootloader_must_match_the_selected_can_target() -> Result<()> {
        let mut mock = Mock {
            response: vec![],
            corrupt_read: false,
            commands: vec![],
            block: vec![],
        };
        let mut session = Session::new(&mut mock);
        session.verify_uuid([1, 2, 3, 4, 5, 6])?;
        assert!(session.verify_uuid([1, 2, 3, 4, 5, 7]).is_err());
        assert_eq!(mock.commands, [GET_CANBUS_ID, GET_CANBUS_ID]);
        Ok(())
    }
}
