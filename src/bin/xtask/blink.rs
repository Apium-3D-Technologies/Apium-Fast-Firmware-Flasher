use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use espflash::{
    flasher::{FlashData, FlashSettings, FlashSize},
    image_format::idf::IdfBootloaderFormat,
    target::Chip,
};
use fff::{
    boards::{self, Board, Protocol},
    firmware::{self, Segment, Source},
};
use sha2::{Digest, Sha256};

#[path = "blink/toolchain.rs"]
mod toolchain;

const RP2040: &str = "thumbv6m-none-eabi";
const RP2350: &str = "thumbv8m.main-none-eabihf";

struct Target {
    name: &'static str,
    board: &'static str,
    artifact_id: Option<&'static str>,
    package: &'static str,
    triple: &'static str,
    feature: &'static str,
}

impl Target {
    fn artifact_basename(&self) -> String {
        let id = self.artifact_id.unwrap_or(self.board);
        id.replace(['-', '.'], "_")
    }
}

const fn avr(name: &'static str, board: &'static str) -> Target {
    Target {
        name,
        board,
        artifact_id: None,
        package: "blink-avr",
        triple: "avr-none",
        feature: name,
    }
}

const fn stm32(name: &'static str, board: &'static str, feature: &'static str) -> Target {
    Target {
        name,
        board,
        artifact_id: None,
        package: "blink-stm32",
        triple: "thumbv7em-none-eabihf",
        feature,
    }
}

const fn rp(
    name: &'static str,
    board: &'static str,
    feature: &'static str,
    triple: &'static str,
) -> Target {
    Target {
        name,
        board,
        artifact_id: None,
        package: "blink-rp",
        triple,
        feature,
    }
}

const fn esp(name: &'static str, feature: &'static str, triple: &'static str) -> Target {
    Target {
        name,
        board: name,
        artifact_id: None,
        package: "blink-esp",
        triple,
        feature,
    }
}

const TARGETS: &[Target] = &[
    avr("atmega168", "arduino-nano-atmega168"),
    avr("atmega328p", "arduino-nano-atmega328p"),
    avr("atmega2560", "arduino-mega-2560"),
    avr("atmega4809", "arduino-nano-every"),
    avr("atmega32u4", "arduino-leonardo"),
    avr("pro-micro-16mhz", "pro-micro-16mhz"),
    avr("pro-micro-8mhz", "pro-micro-8mhz"),
    Target {
        name: "sam3x8e",
        board: "arduino-due-programming",
        artifact_id: Some("arduino-due"),
        package: "blink-due",
        triple: "thumbv7m-none-eabi",
        feature: "",
    },
    Target {
        name: "stm32f103c8",
        board: "stm32f103c8",
        artifact_id: None,
        package: "blink-stm32",
        triple: "thumbv7m-none-eabi",
        feature: "blue-pill-c8",
    },
    Target {
        name: "stm32f103cb",
        board: "stm32f103cb",
        artifact_id: None,
        package: "blink-stm32",
        triple: "thumbv7m-none-eabi",
        feature: "blue-pill-cb",
    },
    stm32("stm32f401cc", "stm32f401cc", "black-pill-f401"),
    stm32("stm32f411ce", "stm32f411ce", "black-pill-f411"),
    stm32("stm32f446", "nucleo-f446re", "nucleo"),
    stm32("stm32f446-octopus", "btt-octopus-v1.1-f446", "octopus"),
    rp("rp2040", "pico", "pico", RP2040),
    rp("rp2040-pico-w", "pico-w", "pico-w", RP2040),
    rp(
        "rp2040-nano-connect",
        "arduino-nano-rp2040-connect",
        "nano-connect",
        RP2040,
    ),
    rp("rp2040-skr-pico", "btt-skr-pico-v1.0", "skr-pico", RP2040),
    rp("rp2350", "pico-2", "pico-2", RP2350),
    rp("rp2350-pico-2-w", "pico-2-w", "pico-2-w", RP2350),
    esp("esp32", "esp32", "xtensa-esp32-none-elf"),
    Target {
        name: "esp32-gpio2",
        board: "esp32",
        artifact_id: Some("esp32-gpio2"),
        ..esp("esp32", "esp32-gpio2", "xtensa-esp32-none-elf")
    },
    esp("esp32-s2", "esp32s2", "xtensa-esp32s2-none-elf"),
    esp("esp32-s3", "esp32s3", "xtensa-esp32s3-none-elf"),
    esp("esp32-c3", "esp32c3", "riscv32imc-unknown-none-elf"),
    esp("esp32-c6", "esp32c6", "riscv32imac-unknown-none-elf"),
    esp("esp32-h2", "esp32h2", "riscv32imac-unknown-none-elf"),
];

fn firmware_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("test-firmware")
}

fn lock_build_dir(build_dir: &Path) -> Result<File> {
    fs::create_dir_all(build_dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(build_dir.join("blink.lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub(super) fn setup() -> Result<()> {
    let root = firmware_root();
    let build_dir = root.join("target");
    let _lock = lock_build_dir(&build_dir)?;
    toolchain::Toolchains::prepare(&root, &build_dir, TARGETS.iter())?;
    println!(
        "Prepared firmware toolchains for all {} targets.",
        TARGETS.len()
    );
    Ok(())
}

pub(super) fn build(args: &[String]) -> Result<()> {
    if args.is_empty() || matches!(args, [arg] if arg == "--list") {
        println!(
            "Build with: task build-firmware -- --all or task build-firmware -- --CONTROLLER\n"
        );
        println!("{:<24} {:<28} Filename stem", "Selector", "Board profile");
        for target in TARGETS {
            println!(
                "{:<24} {:<28} {}",
                target.name,
                target.board,
                target.artifact_basename()
            );
        }
        return Ok(());
    }
    let selected = if matches!(args, [arg] if arg == "--all") {
        TARGETS.iter().collect::<Vec<_>>()
    } else {
        let mut seen = BTreeSet::new();
        let mut selected = Vec::new();
        for arg in args {
            let name = arg.strip_prefix("--").unwrap_or(arg);
            let target = TARGETS
                .iter()
                .find(|target| target.name == name || target.board == name)
                .with_context(|| {
                    format!("Unknown firmware target `{arg}`. Run `task build-firmware -- --list`.")
                })?;
            if seen.insert(target.name) {
                selected.push(target);
            }
        }
        selected
    };

    let root = firmware_root();
    let build_dir = root.join("target");
    let out = root.join("out");
    let _lock = lock_build_dir(&build_dir)?;
    fs::create_dir_all(&out)?;
    let tools = toolchain::Toolchains::prepare(&root, &build_dir, selected.iter().copied())?;

    let mut failed = Vec::new();
    for target in selected {
        println!("Building blink firmware for {}", target.name);
        if let Err(error) = build_one(target, &root, &build_dir, &out, &tools) {
            eprintln!("{}: {error:#}", target.name);
            failed.push(target.name);
        }
    }
    ensure!(
        failed.is_empty(),
        "Could not build blink firmware for: {}",
        failed.join(", ")
    );
    Ok(())
}

fn build_one(
    target: &Target,
    root: &Path,
    build_dir: &Path,
    out: &Path,
    tools: &toolchain::Toolchains,
) -> Result<()> {
    let board = boards::get(target.board)?;
    let avr = target.triple == "avr-none";
    let xtensa = target.triple.starts_with("xtensa-");
    let mut cargo = tools.cargo(target);
    cargo.current_dir(root).args([
        "build",
        "--locked",
        "--release",
        "--target",
        target.triple,
        "--package",
        target.package,
    ]);
    cargo.arg("--target-dir").arg(build_dir);
    if !target.feature.is_empty() {
        cargo.args(["--features", target.feature]);
    }
    let flags = if avr {
        cargo.arg("-Zbuild-std=core");
        vec![
            format!("-Ctarget-cpu={}", board.mcu),
            tools.linker_flag(target)?,
        ]
    } else if board.protocol == Protocol::Esp {
        let mut flags = vec!["-Clink-arg=-Tlinkall.x".into()];
        if xtensa {
            cargo.arg("-Zbuild-std=core,alloc");
            flags.push(tools.linker_flag(target)?);
        }
        flags
    } else {
        let memory = memory_layout(target, board);
        let digest = format!("{:x}", Sha256::digest(memory.as_bytes()));
        let linker = build_dir.join("linker").join(digest);
        fs::create_dir_all(&linker)?;
        let memory_file = linker.join("memory.x");
        if fs::read_to_string(&memory_file).as_deref().ok() != Some(&memory) {
            fs::write(&memory_file, memory)?;
        }
        let mut flags = vec![
            format!("-Lnative={}", linker.display()),
            "-Clink-arg=--nmagic".into(),
            "-Clink-arg=-Tlink.x".into(),
        ];
        if target.triple == RP2040 {
            flags.push("-Clink-arg=-Tlink-rp.x".into());
        }
        flags
    };
    cargo.env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"));
    super::run(&mut cargo)
        .context("See doc/test-firmware.md for the firmware build prerequisites")?;

    let mut elf = build_dir
        .join(target.triple)
        .join("release")
        .join(target.package);
    if avr {
        elf.set_extension("elf");
    }
    let staging = tempfile::tempdir_in(out)?;
    let basename = target.artifact_basename();
    let file = |ext: &str| staging.path().join(format!("{basename}.{ext}"));
    let formats: &[&str] = match board.protocol {
        Protocol::Esp => {
            let bytes = esp_image(&elf, board)?;
            firmware::write_hex(
                File::create(file("hex"))?,
                &[Segment {
                    address: 0,
                    data: bytes.clone(),
                }],
            )?;
            fs::write(file("bin"), bytes)?;
            fs::copy(&elf, file("elf"))?;
            &["bin", "hex", "elf"]
        }
        Protocol::Uf2 => {
            let segments = firmware::read_flash_elf(&elf, board)?;
            fs::write(
                file("uf2"),
                uf2(&segments, board.family.context("Missing UF2 family")?)?,
            )?;
            fs::write(
                file("bin"),
                flat_binary(
                    segments.iter().map(|s| (s.address, s.data.as_slice())),
                    board.flash_start,
                )?,
            )?;
            firmware::write_hex(File::create(file("hex"))?, &segments)?;
            fs::copy(&elf, file("elf"))?;
            &["bin", "hex", "elf", "uf2"]
        }
        _ => {
            let segments = firmware::read_flash_elf(&elf, board)?;
            let offset = board.offset.context("Missing raw binary offset")?;
            fs::write(
                file("bin"),
                flat_binary(
                    segments.iter().map(|s| (s.address, s.data.as_slice())),
                    offset,
                )?,
            )?;
            firmware::write_hex(File::create(file("hex"))?, &segments)?;
            fs::copy(&elf, file("elf"))?;
            &["bin", "hex", "elf"]
        }
    };
    for ext in formats {
        if board.protocol == Protocol::Esp && *ext != "bin" {
            continue;
        }
        firmware::load(
            &Source::File {
                path: file(ext),
                offset: (board.protocol == Protocol::Esp).then_some(0),
            },
            board,
            if board.supports(Protocol::Picoboot) {
                Protocol::Picoboot
            } else {
                board.protocol
            },
        )?;
    }
    for ext in formats {
        let dest = out.join(format!("{basename}.{ext}"));
        let mut published = tempfile::NamedTempFile::new_in(out)?;
        std::io::copy(&mut File::open(file(ext))?, &mut published)?;
        published.persist(&dest)?;
        println!("{}", dest.display());
    }
    Ok(())
}

fn memory_layout(target: &Target, board: &Board) -> String {
    let (ram, ram_len) = if let (Some(start), Some(size)) =
        (board.controller().ram_start, board.controller().ram_size)
    {
        (start, size)
    } else {
        match target.triple {
            RP2040 => (0x2000_0000, 264 * 1024),
            RP2350 => (0x2000_0000, 512 * 1024),
            "thumbv7m-none-eabi" => (0x2007_0000, 96 * 1024),
            _ => (0x2000_0000, 128 * 1024),
        }
    };
    let mut flash = board.flash_start;
    let boot2 = if target.triple == RP2040 {
        flash += 256;
        "  BOOT2 : ORIGIN = 0x10000000, LENGTH = 256\n"
    } else {
        ""
    };
    let flash_len = board.flash_end - flash;
    let mut script = format!(
        "MEMORY {{\n{boot2}  FLASH : ORIGIN = 0x{flash:08x}, LENGTH = {flash_len}\n  RAM : ORIGIN = 0x{ram:08x}, LENGTH = {ram_len}\n}}\n"
    );
    if target.triple == RP2350 {
        script.push_str("SECTIONS { .start_block : ALIGN(4) { KEEP(*(.start_block)) } > FLASH } INSERT AFTER .vector_table;\n_stext = ALIGN(ADDR(.start_block) + SIZEOF(.start_block), 8);\n");
    }
    script
}

fn flat_binary<'a>(
    segments: impl IntoIterator<Item = (u32, &'a [u8])>,
    offset: u32,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for (address, data) in segments {
        let start = address
            .checked_sub(offset)
            .context("Image segment precedes the binary offset")? as usize;
        ensure!(
            start >= bytes.len(),
            "Image segments overlap or are out of order"
        );
        bytes.resize(start, 0xff);
        bytes.extend_from_slice(data);
    }
    ensure!(!bytes.is_empty(), "Image contains no flash data");
    Ok(bytes)
}

fn esp_image(elf: &Path, board: &Board) -> Result<Vec<u8>> {
    let chip = board.mcu.parse::<Chip>()?;
    let elf = fs::read(elf)?;
    let cfg = FlashData::new(
        FlashSettings::new(None, Some(FlashSize::_4Mb), None),
        0,
        None,
        chip,
        chip.default_xtal_frequency(),
    );
    let segments = IdfBootloaderFormat::new(&elf, &cfg, None, None, None, None)?
        .flash_segments()
        .collect::<Vec<_>>();
    flat_binary(
        segments
            .iter()
            .map(|segment| (segment.addr, segment.data())),
        0,
    )
}

fn uf2(segments: &[Segment], family: u32) -> Result<Vec<u8>> {
    const PAGE: usize = 256;
    let mut pages = BTreeMap::new();
    for segment in segments {
        let mut address = segment.address;
        let mut remaining = segment.data.as_slice();
        while !remaining.is_empty() {
            let page_address = address & !(PAGE as u32 - 1);
            let offset = (address - page_address) as usize;
            let length = (PAGE - offset).min(remaining.len());
            pages.entry(page_address).or_insert([0xff; PAGE])[offset..offset + length]
                .copy_from_slice(&remaining[..length]);
            address += length as u32;
            remaining = &remaining[length..];
        }
    }
    let count = u32::try_from(pages.len())?;
    if count == 0 {
        bail!("UF2 contains no flash pages");
    }
    let mut result = Vec::with_capacity(pages.len() * 512);
    for (number, (address, bytes)) in pages.into_iter().enumerate() {
        let mut block = [0; 512];
        for (index, value) in [
            0x0a32_4655,
            0x9e5d_5157,
            0x2000,
            address,
            PAGE as u32,
            number as u32,
            count,
            family,
        ]
        .into_iter()
        .enumerate()
        {
            block[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        block[32..32 + PAGE].copy_from_slice(&bytes);
        block[508..].copy_from_slice(&0x0ab1_6f30_u32.to_le_bytes());
        result.extend_from_slice(&block);
    }
    Ok(result)
}
