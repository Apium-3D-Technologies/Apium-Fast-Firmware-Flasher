//! Programming speeds are independent of the application's console baud rate.
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BaudMode {
    Auto,
    Fixed(u32),
}

impl BaudMode {
    pub fn fixed(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Fixed(rate) => Some(rate),
        }
    }
}

impl FromStr for BaudMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        value
            .parse::<u32>()
            .ok()
            .filter(|rate| *rate > 0)
            .map(Self::Fixed)
            .ok_or_else(|| "Use auto or a positive baud rate".into())
    }
}

pub(super) const CANDIDATES: [u32; 6] = [2_000_000, 1_500_000, 921_600, 460_800, 230_400, 115_200];
pub(super) const PROBE_BYTES: u32 = 16 * 1024;

pub(super) fn candidates(requested: Option<u32>, recovery: u8, previous: Option<u32>) -> Vec<u32> {
    if let Some(rate) = requested {
        return vec![rate];
    }
    let start = if recovery > 0 {
        previous
            .and_then(|rate| CANDIDATES.iter().position(|candidate| *candidate == rate))
            .map(|index| (index + 1).min(CANDIDATES.len() - 1))
            .unwrap_or(0)
    } else {
        0
    };
    CANDIDATES[start..].to_vec()
}

pub(super) fn native_usb(target: &crate::devices::Device) -> bool {
    // Espressif's hardware Serial/JTAG interface. USB CDC line coding does not
    // set the physical USB link speed; do not benchmark UART divisors here.
    target.vid == Some(0x303a) && target.pid == Some(0x1001)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_steps_down_from_the_rate_that_actually_failed() {
        assert_eq!(candidates(None, 1, Some(921600)), [460800, 230400, 115200]);
        assert_eq!(candidates(Some(921600), 2, Some(921600)), [921600]);
        assert_eq!(candidates(None, 2, Some(115200)), [115200]);
    }
    #[test]
    fn fixed_rates_are_explicit_and_zero_is_never_an_auto_alias() {
        assert_eq!("auto".parse::<BaudMode>(), Ok(BaudMode::Auto));
        assert_eq!("921600".parse::<BaudMode>(), Ok(BaudMode::Fixed(921600)));
        for invalid in ["0", "-1", "4294967296", "fast", ""] {
            assert!(invalid.parse::<BaudMode>().is_err());
        }
    }
}
