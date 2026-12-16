//! Convert backend-local measurements to one upload percentage for both UIs.
//! Phase weights describe work, not time. A silent device never advances a timer.
use super::{Erase, Job, Prepared, Progress, Protocol, Stage};

pub(super) fn sector_bytes(sectors: &[(u16, crate::firmware::Range)]) -> u64 {
    sectors
        .iter()
        .map(|(_, r)| u64::from(r.end - r.start))
        .sum()
}

impl Job<'_> {
    pub(super) fn preserving(&mut self, done: u64, total: u64) {
        self.emit(
            Stage::Connecting,
            "Preparing flash sectors",
            Some(done as f64 / total as f64),
        );
    }

    pub(super) fn checking_blank(&mut self, total: u64) {
        self.emit(
            Stage::Verifying,
            "Verifying erased flash",
            Some(self.evidence.bytes_verified as f64 / total as f64),
        );
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Scale {
    // The transport already counts the entire transfer (including Pico readback).
    Direct,
    // Repeated erase/write/verify cycles share a single sector or segment counter.
    Sectors,
    // Each phase has its own counter starting at zero.
    Phases {
        read_end: u8,
        erase_end: u8,
        write_end: u8,
    },
    Erase,
}

pub(crate) fn interleaved(protocol: Protocol, mcu: &str) -> bool {
    matches!(
        protocol,
        Protocol::Picoboot | Protocol::Swd | Protocol::Jtag
    ) || (protocol == Protocol::Esp && mcu != "esp8266")
}

impl Scale {
    pub(super) fn upload(plan: &Prepared) -> Self {
        Self::for_protocol(plan.protocol, &plan.board.mcu, plan.settings.erase)
    }

    fn for_protocol(protocol: Protocol, mcu: &str, erase: Erase) -> Self {
        if matches!(
            protocol,
            Protocol::Picoboot | Protocol::Uf2 | Protocol::ArduinoDfu
        ) {
            return Self::Direct;
        }
        if interleaved(protocol, mcu) {
            return Self::Sectors;
        }
        let preserve = erase == Erase::Page;
        let (read_end, erase_end) = match protocol {
            Protocol::Stm32Dfu | Protocol::Stm32Uart => (if preserve { 10 } else { 0 }, 20),
            Protocol::Esp if preserve => (10, 10),
            Protocol::Esp | Protocol::SamBa | Protocol::Bossac => (0, 10),
            _ => (0, 0),
        };
        Self::Phases {
            read_end,
            erase_end,
            write_end: erase_end + (100 - erase_end) / 2,
        }
    }

    fn range(self, stage: Stage) -> (u8, u8) {
        if stage == Stage::Restarting && !matches!(self, Self::Direct) {
            return (99, 99);
        }
        match self {
            Self::Direct => (0, 100),
            Self::Sectors => match stage {
                Stage::Reading => (0, 10),
                Stage::Erasing | Stage::Writing | Stage::Verifying => (10, 100),
                _ => (0, 0),
            },
            Self::Phases {
                read_end,
                erase_end,
                write_end,
            } => match stage {
                Stage::Reading => (0, read_end),
                Stage::Erasing => (read_end, erase_end),
                Stage::Writing => (erase_end, write_end),
                Stage::Verifying => (write_end, 100),
                _ => (0, 0),
            },
            Self::Erase => match stage {
                Stage::Erasing | Stage::Writing => (0, 50),
                Stage::Verifying => (50, 100),
                _ => (0, 0),
            },
        }
    }

    /// Keep a high-water mark across retries. Forward prompts and phase changes
    /// even when the displayed percentage stays the same. Job.stage remains raw.
    pub(crate) fn track<T, E>(
        self,
        mut send: impl FnMut(Progress),
        action: impl FnOnce(&mut dyn FnMut(Progress)) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut last: Option<Progress> = None;
        let mut percent = 0;
        let result = action(&mut |mut update| {
            if update.stage == Stage::Connecting && update.fraction.is_some() {
                update.stage = Stage::Reading;
            }
            let (start, end) = self.range(update.stage);
            let part = update
                .fraction
                .filter(|v| v.is_finite())
                .unwrap_or_default()
                .clamp(0.0, 1.0);
            let value = f64::from(start) + part * f64::from(end - start);
            // Only the successful return of the entire operation earns 100%.
            percent = percent.max(((value + 1e-9) as u8).min(99));
            update.fraction = Some(f64::from(percent) / 100.0);
            if matches!(self, Self::Sectors)
                && matches!(
                    update.stage,
                    Stage::Erasing | Stage::Writing | Stage::Verifying
                )
            {
                update.stage = Stage::Writing;
            }
            if last.as_ref().is_some_and(|prev| {
                prev.stage == update.stage
                    && prev.message == update.message
                    && prev.fraction == update.fraction
            }) {
                return;
            }
            last = Some(update.clone());
            send(update);
        })?;
        if let Some(mut update) = last {
            update.fraction = Some(1.0);
            send(update);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simulate(scale: Scale, steps: &[(Stage, Option<f64>)], success: bool) -> Vec<u8> {
        let mut values = Vec::new();
        let result = scale.track(
            |p| values.push((p.fraction.unwrap() * 100.0).round() as u8),
            |send| {
                for &(stage, fraction) in steps {
                    send(Progress {
                        stage,
                        fraction,
                        message: "Transfer".into(),
                    });
                }
                success.then_some(()).ok_or(())
            },
        );
        assert_eq!(result.is_ok(), success);
        assert!(values.is_sorted());
        assert_eq!(
            values.iter().filter(|&&v| v == 100).count(),
            usize::from(success)
        );
        values
    }

    #[test]
    fn staged_uploads_reserve_work_for_verification() {
        use Stage::*;
        for protocol in [
            Protocol::Avr109,
            Protocol::AvrProgrammer,
            Protocol::Jtag2Updi,
            Protocol::Stk500v1,
            Protocol::Stk500v2,
            Protocol::Bossac,
            Protocol::SamBa,
            Protocol::Stm32Dfu,
            Protocol::Stm32Uart,
            Protocol::Esp,
        ] {
            for erase in [Erase::Page, Erase::Chip] {
                let values = simulate(
                    Scale::for_protocol(protocol, "esp8266", erase),
                    &[
                        (Connecting, None),
                        (Erasing, None),
                        (Writing, Some(0.5)),
                        (Writing, Some(1.0)),
                        (Verifying, None),
                        (Verifying, Some(0.5)),
                        (Verifying, Some(1.0)),
                        (Restarting, None),
                    ],
                    true,
                );
                assert_eq!(values[0], 0);
                assert!(values[2] < values[3]);
                assert_eq!(values[3], values[4]);
                assert!(values[4] < values[5] && values[5] < 99);
                assert!(values.ends_with(&[99, 100]));
            }
        }
    }

    #[test]
    fn retries_do_not_rewind_or_announce_failed_completion() {
        use Stage::*;
        assert_eq!(
            simulate(
                Scale::Erase,
                &[
                    (Erasing, Some(0.5)),
                    (Verifying, Some(0.5)),
                    (Connecting, None),
                    (WaitingForBootloader, None),
                    (Erasing, Some(0.0)),
                    (Verifying, Some(1.0)),
                    (Restarting, None),
                ],
                false
            ),
            [25, 75, 75, 75, 75, 99, 99]
        );
    }

    #[test]
    fn repeated_sector_phases_are_coalesced_by_percent() {
        use Stage::*;
        for protocol in [Protocol::Swd, Protocol::Jtag, Protocol::Esp] {
            let scale = Scale::for_protocol(protocol, "esp32", Erase::Page);
            assert_eq!(
                simulate(
                    scale,
                    &[
                        (Reading, Some(0.5)),
                        (Erasing, Some(0.0)),
                        (Writing, Some(0.001)),
                        (Verifying, Some(0.5)),
                        (Erasing, Some(0.5)),
                        (Writing, Some(0.8)),
                        (Verifying, Some(1.0)),
                    ],
                    true
                ),
                [5, 10, 55, 82, 99, 100]
            );
        }
    }

    #[test]
    fn direct_transfers_keep_their_own_percent_and_wait_for_success() {
        use Stage::*;
        for protocol in [Protocol::Picoboot, Protocol::Uf2, Protocol::ArduinoDfu] {
            let scale = Scale::for_protocol(protocol, "", Erase::Page);
            assert_eq!(
                simulate(
                    scale,
                    &[
                        (Writing, Some(0.29)),
                        (Writing, Some(f64::NAN)),
                        (Writing, Some(0.99)),
                        (Writing, Some(1.0)),
                        (Restarting, None),
                    ],
                    true
                ),
                [29, 99, 99, 100]
            );
        }
    }
}
