"""Record the simulated FFF TUI and regenerate the README showcase GIF."""

import argparse
from functools import lru_cache
from itertools import accumulate
import json
from math import ceil
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from PIL import Image, ImageColor, ImageDraw, ImageFont


ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "doc" / "resource" / "showcase.gif"
PLAYBACK_MS = 60_000
GIF_TICK_MS = 10
BACKGROUND = "#11151C"
PANEL = "#1B212B"
BORDER = "#343E4E"
TEXT = "#E3E9F1"
TRANSPARENT = 255
BRAILLE_DOTS = ((0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3))
ANSI = {
    "Black": "#0C0F14",
    "Red": "#EF7580",
    "Green": "#73DB9A",
    "Yellow": "#E7BF66",
    "Blue": "#86AFFF",
    "Magenta": "#DA9FF1",
    "Cyan": "#70D8E8",
    "Gray": "#CBD4E0",
    "DarkGray": "#93A0B2",
    "LightRed": "#FF8C96",
    "LightGreen": "#ABEB90",
    "LightYellow": "#FFE198",
    "LightBlue": "#B1CBFF",
    "LightMagenta": "#F1BBFF",
    "LightCyan": "#A4EDFA",
    "White": "#FFFFFF",
}


def load_font(path, size):
    if path:
        return ImageFont.truetype(str(path), size)
    windows_fonts = Path(os.environ.get("WINDIR", "C:/Windows")) / "Fonts"
    for candidate in (
        "DejaVuSansMono.ttf",
        windows_fonts / "CascadiaMono.ttf",
        windows_fonts / "consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
    ):
        try:
            return ImageFont.truetype(str(candidate), size)
        except OSError:
            continue
    raise OSError("No monospace font found. Install DejaVu Sans Mono or pass --font.")


@lru_cache(maxsize=32)
def dim_color(foreground, background):
    fg = ImageColor.getrgb(foreground)
    bg = ImageColor.getrgb(background)
    return tuple(round(base + (channel - base) * 0.65) for channel, base in zip(fg, bg))


class TerminalRenderer:
    def __init__(self, columns, rows, font_path):
        self.font = load_font(font_path, 18)
        self.label_font = load_font(font_path, 14)
        ascent, descent = self.font.getmetrics()
        self.cell_width = ceil(self.font.getlength("M"))
        self.cell_height = ascent + descent
        self.ascent = ascent
        self.left = 18
        self.top = 53
        self.size = (
            2 * self.left + columns * self.cell_width,
            self.top + rows * self.cell_height + 12,
        )
        self.chrome = self.draw_chrome()

    def draw_chrome(self):
        width, height = self.size
        image = Image.new("RGB", self.size, BACKGROUND)
        draw = ImageDraw.Draw(image)
        draw.rectangle((0, 0, width - 1, 41), fill=PANEL)
        draw.line((0, 41, width - 1, 41), fill=BORDER)
        draw.rounded_rectangle((18, 12, 35, 29), radius=4, fill="#BA0713")
        draw.text((26, 21), ">", font=self.label_font, fill="#FFFFFF", anchor="mm")
        draw.text((45, 21), "fff", font=self.label_font, fill=TEXT, anchor="lm")
        draw.rounded_rectangle((0, 0, width - 1, height - 1), radius=12, outline=BORDER)
        return image

    def draw_symbol(self, draw, x, y, symbol, foreground, bold):
        if symbol == "█":
            draw.rectangle(
                (x, y, x + self.cell_width - 1, y + self.cell_height - 1), fill=foreground
            )
        elif len(symbol) == 1 and "\u2800" <= symbol <= "\u28ff":
            # Some monospace fonts lack Braille, which Ratatui uses for the plot.
            dots = ord(symbol) - 0x2800
            for index, (column, row) in enumerate(BRAILLE_DOTS):
                if dots & (1 << index):
                    px = x + (2 * column + 1) * self.cell_width // 4
                    py = y + (2 * row + 1) * self.cell_height // 8
                    draw.ellipse((px - 1, py - 1, px + 1, py + 1), fill=foreground)
        elif symbol != " ":
            position = (x, y + self.ascent)
            draw.text(position, symbol, font=self.font, fill=foreground, anchor="ls")
            if bold:
                draw.text((x + 1, y + self.ascent), symbol, font=self.font, fill=foreground, anchor="ls")

    def render(self, frame):
        image = self.chrome.copy()
        draw = ImageDraw.Draw(image)
        for cell in frame["cells"]:
            x = self.left + cell["x"] * self.cell_width
            y = self.top + cell["y"] * self.cell_height
            fg, bg = cell["foreground"], cell["background"]
            fg = TEXT if fg == "Reset" else ANSI.get(fg, fg)
            bg = BACKGROUND if bg == "Reset" else ANSI.get(bg, bg)
            if cell["reversed"]:
                fg, bg = bg, fg
            if cell["dim"]:
                fg = dim_color(fg, bg)
            if bg != BACKGROUND:
                draw.rectangle((x, y, x + self.cell_width - 1, y + self.cell_height - 1), fill=bg)
            self.draw_symbol(draw, x, y, cell["symbol"], fg, cell["bold"])

        return image


def playback_delays(frames):
    source_delays = [frame["duration_ms"] for frame in frames]
    source_total = sum(source_delays)
    if source_total <= 0:
        raise ValueError("The recorder produced no timed frames.")
    target_ticks = PLAYBACK_MS // GIF_TICK_MS
    # Round cumulative times to GIF ticks so rounding cannot change the total duration.
    end_ticks = [
        (elapsed * target_ticks + source_total // 2) // source_total
        for elapsed in accumulate(source_delays, initial=0)
    ]
    return [(end - start) * GIF_TICK_MS for start, end in zip(end_ticks, end_ticks[1:])]


def write_gif(frames, output, font_path):
    delays = playback_delays(frames)
    renderer = TerminalRenderer(frames[0]["columns"], frames[0]["rows"], font_path)
    width, height = renderer.size
    samples = [
        frame for i, frame in enumerate(frames) if i % 6 == 0 or frame["duration_ms"] > 250
    ]
    thumb_size = (width // 4, height // 4)
    palette_sheet = Image.new("RGB", (thumb_size[0], thumb_size[1] * len(samples)))
    for index, frame in enumerate(samples):
        thumbnail = renderer.render(frame).resize(thumb_size, Image.Resampling.NEAREST)
        palette_sheet.paste(thumbnail, (0, index * thumb_size[1]))
    # Keep a shared palette across the animation and reserve one index for rounded corners.
    palette = palette_sheet.quantize(colors=TRANSPARENT)
    colors = palette.getpalette()[: 3 * TRANSPARENT]
    colors.extend([0] * (3 * TRANSPARENT - len(colors)))
    palette.putpalette(colors + colors[:3])
    corners = Image.new("L", renderer.size, 255)
    ImageDraw.Draw(corners).rounded_rectangle((0, 0, width - 1, height - 1), radius=12, fill=0)
    opaque_indices = list(range(TRANSPARENT)) + [0]
    indexed = []
    for frame in frames:
        image = renderer.render(frame).quantize(palette=palette, dither=Image.Dither.NONE)
        image = image.point(opaque_indices)
        image.paste(TRANSPARENT, mask=corners)
        indexed.append(image)
    indexed[0].save(
        output,
        save_all=True,
        append_images=indexed[1:],
        duration=delays,
        loop=0,
        optimize=True,
        transparency=TRANSPARENT,
        background=TRANSPARENT,
        disposal=1,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=OUTPUT, help="override the GIF destination")
    parser.add_argument("--font", type=Path, help="use a custom monospace TTF/OTF font")
    args = parser.parse_args()
    output = args.output.resolve()

    try:
        output.parent.mkdir(parents=True, exist_ok=True)
        with TemporaryDirectory(prefix="fff-showcase-", dir=output.parent) as directory:
            work = Path(directory)
            captures = work / "frames.jsonl"
            print("Capturing the FFF TUI…", flush=True)
            with captures.open("wb") as stream:
                subprocess.run(
                    [
                        "cargo", "run", "--quiet", "--locked", "--profile", "nodebug",
                        "--features", "showcase", "--example", "showcase",
                    ],
                    cwd=ROOT,
                    check=True,
                    stdout=stream,
                )
            frames = [json.loads(line) for line in captures.read_text(encoding="utf-8").splitlines()]
            temporary_gif = work / "showcase.gif"
            write_gif(frames, temporary_gif, args.font)
            temporary_gif.replace(output)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Showcase generation failed: {error}\n")
    print(f"Wrote {output} ({PLAYBACK_MS / 1000:g} seconds).")


if __name__ == "__main__":
    main()
