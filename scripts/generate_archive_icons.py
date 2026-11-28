#!/usr/bin/env python3
"""Regenerate the Windows file-association icons for AuraArc archives.

Requires ImageMagick (`convert`). The source is a compact, label-free archive
sheet: a folded document with a zipper glyph. Format colors remain distinct,
while `.aura` reuses the app's orbital mark instead of a letter.
"""

from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ICON_DIR = ROOT / "crates" / "auraarc-app" / "assets" / "icons"
SIZES = (256, 128, 96, 64, 48, 40, 32, 24, 20, 16)

# Accent colors retain the existing format-family distinctions without relying
# on tiny, blurred extension text at small Windows Explorer sizes.
FORMATS = {
    "7z": "#9272F4",
    "ar": "#8290A6",
    "aura": "#26C5EF",
    "bz2": "#EA9A37",
    "cab": "#4F9BEF",
    "cpio": "#DB953A",
    "gz": "#49B66B",
    "jar": "#9EA53C",
    "lha": "#D86FA9",
    "lzh": "#A579DA",
    "rar": "#E16B75",
    "tar": "#31B9AB",
    "tbz2": "#E79A35",
    "tgz": "#69B46B",
    "txz": "#5899DC",
    "tzst": "#95B84D",
    "xz": "#39B7D2",
    "zip": "#438FE0",
    "zst": "#36A991",
    "zstd": "#8EAC4B",
}

PAGE = (
    "path 'M 77,26 L 151,26 L 199,74 L 199,219 "
    "C 199,229 192,236 182,236 L 77,236 "
    "C 67,236 58,228 58,217 L 58,45 "
    "C 58,34 66,26 77,26 Z'"
)
FOLD = (
    "path 'M 151,27 L 151,58 C 151,67 158,74 167,74 L 198,74 Z'"
)
FOLD_LINE = (
    "path 'M 151,27 L 151,58 C 151,67 158,74 167,74 L 198,74'"
)


def mix_with_white(color: str, amount: float) -> str:
    rgb = [int(color[i : i + 2], 16) for i in (1, 3, 5)]
    light = [round(channel * (1 - amount) + 255 * amount) for channel in rgb]
    return "#" + "".join(f"{channel:02X}" for channel in light)


def draw_args(extension: str, accent: str) -> list[str]:
    pale = mix_with_white(accent, 0.84)
    args = ["-size", "256x256", "xc:none"]

    # A quiet, offset paper edge gives the icon depth without a colored tile.
    args += ["-fill", pale, "-stroke", "none", "-draw", f"translate 6,7 {PAGE}"]
    args += [
        "-fill",
        "#F8FAFC",
        "-stroke",
        "#C8D3E1",
        "-strokewidth",
        "7",
        "-draw",
        PAGE,
    ]
    args += ["-fill", pale, "-stroke", "none", "-draw", FOLD]
    args += [
        "-fill",
        "none",
        "-stroke",
        accent,
        "-strokewidth",
        "4",
        "-draw",
        FOLD_LINE,
    ]

    if extension == "aura":
        # Match AuraArc's non-letter orbital app mark on its own archive format.
        args += [
            "-fill",
            "#8758F5",
            "-stroke",
            "none",
            "-draw",
            "circle 139,115 177,115",
            "-fill",
            "#27C5EF",
            "-draw",
            "circle 117,149 155,149",
            "-fill",
            "#B6E3FF",
            "-draw",
            "circle 127,131 144,131",
        ]
    else:
        args += [
            "-fill",
            pale,
            "-draw",
            "roundrectangle 99,99 157,207 24,24",
            "-fill",
            accent,
            "-draw",
            "roundrectangle 119,105 137,201 9,9",
        ]
        for y in (120, 139, 158, 177, 196):
            args += [
                "-fill",
                "#FFFFFF",
                "-draw",
                f"roundrectangle 118,{y - 3} 138,{y + 3} 3,3",
            ]
    return args


def main() -> None:
    ICON_DIR.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="auraarc-icons-") as tmp:
        tmp_dir = Path(tmp)
        for extension, accent in FORMATS.items():
            source = tmp_dir / f"arch-{extension}-256.png"
            subprocess.run(
                ["convert", *draw_args(extension, accent), str(source)],
                check=True,
            )

            frames = []
            for size in SIZES:
                frame = tmp_dir / f"arch-{extension}-{size}.png"
                subprocess.run(
                    [
                        "convert",
                        str(source),
                        "-filter",
                        "Lanczos",
                        "-resize",
                        f"{size}x{size}",
                        str(frame),
                    ],
                    check=True,
                )
                frames.append(str(frame))

            output = ICON_DIR / f"arch-{extension}.ico"
            subprocess.run(["convert", *frames, str(output)], check=True)
            print(f"generated {output.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
