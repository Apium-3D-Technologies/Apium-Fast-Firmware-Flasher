"""Rebuild the SAM3X SRAM helper or the bundled ATmega16U2 images."""
import argparse
import hashlib
from pathlib import Path
import shutil
import struct
import subprocess
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/due-tools"
SRC = ROOT / "resources/due"
LUFA = "fa2cc3e1c3abab7c971506bd86ca4e28ecc7d288"
DIGEST = "a8e23712281830e32b88ce08d8b474c9cabee396f5bafd6c9cedee3ba81839c6"


def run(*args):
    subprocess.run([shutil.which(args[0]) or args[0], *args[1:]], cwd=OUT, check=True)


def isp():
    (OUT / "isp.ld").write_text("""
    SECTIONS {
      .text 0x20001008 : { *(.text.entry) *(.text*) *(.rodata*) }
      /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
    }
    """)
    run("clang", "--target=arm-none-eabi", "-mcpu=cortex-m3", "-mthumb", "-Os",
        "-Wall", "-Werror", "-ffreestanding", "-c", SRC / "isp.c", "-o", "isp.o")
    run("ld.lld", "-T", "isp.ld", "--entry=entry", "isp.o", "-o", "isp.elf")
    run("llvm-objcopy", "-O", "binary", "--only-section=.text", "isp.elf", "isp.raw")
    data = struct.pack("<II", 0x20010000, 0x20001009) + (OUT / "isp.raw").read_bytes()
    if len(data) > 0xc00:
        raise ValueError("SRAM applet overlaps mailbox")
    return data + bytes(-len(data) % 4)


def bridge():
    archive = OUT / "lufa.zip"
    if not archive.exists():
        urllib.request.urlretrieve(f"https://codeload.github.com/abcminiuser/lufa/zip/{LUFA}", archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != DIGEST:
        raise ValueError("Unexpected LUFA archive")
    with zipfile.ZipFile(archive) as z:
        z.extractall(OUT)
    root = OUT / f"lufa-{LUFA}"
    usb = root / "LUFA/Drivers/USB"
    compiler = shutil.which("avr-gcc") or next(
        (ROOT / "test-firmware/target/toolchains").glob("avr-gcc-*/avr/bin/avr-gcc.exe"))
    tools = Path(compiler).parent
    folder = ROOT / "resources/bridge"
    for model, name in enumerate(["loader", "due", "uno", "mega"]):
        flags = [f"-DMODEL={model}"] if model else [
            "-DUSE_FLASH_DESCRIPTORS", "-Wl,--section-start=.text=0x3000"]
        run(compiler, "-mmcu=atmega16u2", "-DF_CPU=16000000UL", "-DF_USB=16000000UL",
            "-DARCH=ARCH_AVR8", "-DBOARD=BOARD_NONE", "-DUSB_DEVICE_ONLY",
            "-DFIXED_CONTROL_ENDPOINT_SIZE=8", "-DFIXED_NUM_CONFIGURATIONS=1",
            "-Os", "-flto", "-ffunction-sections", "-fdata-sections", *flags,
            "-Wl,--gc-sections", "-I", root, folder / ("bridge.c" if model else "loader.c"),
            *sorted(usb.glob("Core/*.c")), *sorted(usb.glob("Core/AVR8/*.c")),
            usb / "Class/Device/CDCClassDevice.c", "-o", name + ".elf")
        run(tools / "avr-size", name + ".elf")
        run(tools / "avr-objcopy", "-O", "binary", "-R", ".eeprom", name+".elf", name+".raw")
        data = (OUT / (name+".raw")).read_bytes()
        size = 0x3000 if model else 0x1000
        if not data or len(data) > size:
            raise ValueError(f"{name} exceeds its flash region")
        save(folder / (name + ".bin"), data.ljust(size, b"\xff"))


def save(path, data):
    path.write_bytes(data)
    print(path, len(data), hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tool", choices=["isp", "bridge"])
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    if args.tool == "isp":
        save(SRC / "isp.bin", isp())
    else:
        bridge()
