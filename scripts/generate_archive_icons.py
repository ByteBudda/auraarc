#!/usr/bin/env python3
"""Regenerate AuraArc's Windows archive-association icons.

Requires ImageMagick (``convert``) with the DejaVu Sans Bold font installed.
Each format gets a brightly colored folded document and a high-contrast
extension banner, inspired by the attached PPTX icon. The proprietary ``.aura``
format also carries AuraArc's orbital logo.
"""

from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ICON_DIR = ROOT / "crates" / "auraarc-app" / "assets" / "icons"
SIZES = (256, 128, 96, 64, 48, 40, 32, 24, 20, 16)
FONT = "DejaVu-Sans-Bold"

# Main page colors are deliberately vivid and distinct in Explorer. The fold
# and label strip use darker shades of the same format color for white text.
FORMATS = {
    "7z": ("7Z", "#9A79E8"),
    "ar": ("AR", "#8297A8"),
    "aura": ("AURA", "#6657DB"),
    "bz2": ("BZ2", "#E3A03D"),
    "cab": ("CAB", "#4E94E2"),
    "cpio": ("CPIO", "#B9784F"),
    "gz": ("GZ", "#4BAE69"),
    "jar": ("JAR", "#A3B143"),
    "lha": ("LHA", "#D36C9B"),
    "lzh": ("LZH", "#A778D3"),
    "rar": ("RAR", "#DE5965"),
    "tar": ("TAR", "#2DA99B"),
    "tbz2": ("TBZ2", "#E78032"),
    "tgz": ("TGZ", "#59AC72"),
    "txz": ("TXZ", "#588CD8"),
    "tzst": ("TZST", "#8EAE45"),
    "xz": ("XZ", "#35AEC9"),
    "zip": ("ZIP", "#3E83DF"),
    "zst": ("ZST", "#2B9D82"),
    "zstd": ("ZSTD", "#9AA343"),
}

# Document silhouette leaves room for the ribbon to extend past its left edge,
# matching the layered look of the supplied reference.
PAGE = (
    "path 'M 75,6 L 175,6 L 250,82 L 250,224 "
    "C 250,239 239,250 224,250 L 74,250 "
    "C 59,250 48,239 48,224 L 48,33 "
    "C 48,18 60,6 75,6 Z'"
)
FOLD = "path 'M 175,7 L 249,82 L 197,82 C 184,82 175,73 175,60 Z'"
BANNER = "roundrectangle 12,120 215,214 9,9"


def darken(color: str, factor: float) -> str:
    rgb = [int(color[i : i + 2], 16) for i in (1, 3, 5)]
    return "#" + "".join(f"{round(channel * factor):02X}" for channel in rgb)


def font_size(label: str) -> int:
    return {2: 68, 3: 59, 4: 52}.get(len(label), 48)


def draw_logo_args() -> list[str]:
    """Draw the same overlapping violet/cyan orbits as the AuraArc app mark."""
    return [
        "-fill",
        "#8758F5",
        "-stroke",
        "none",
        "-draw",
        "circle 194,153 209,153",
        "-fill",
        "#27C5EF",
        "-draw",
        "circle 184,173 199,173",
        "-fill",
        "#B6E3FF",
        "-draw",
        "circle 192,165 199,165",
    ]


def draw_args(extension: str, label: str, color: str) -> list[str]:
    fold = "#25BBD9" if extension == "aura" else darken(color, 0.78)
    banner = "#252052" if extension == "aura" else darken(color, 0.56)
    args = ["-size", "256x256", "xc:none"]
    args += ["-fill", color, "-stroke", "none", "-draw", PAGE]
    args += ["-fill", fold, "-draw", FOLD]
    args += ["-fill", banner, "-draw", BANNER]

    if extension == "aura":
        # Keep the format name visible while giving AuraArc its own branded mark.
        args += [
            "-font",
            FONT,
            "-pointsize",
            "44",
            "-fill",
            "#FFFFFF",
            "-stroke",
            "none",
            "-gravity",
            "center",
            "-annotate",
            "-34+39",
            label,
        ]
        args += draw_logo_args()
    else:
        args += [
            "-font",
            FONT,
            "-pointsize",
            str(font_size(label)),
            "-fill",
            "#FFFFFF",
            "-stroke",
            "none",
            "-gravity",
            "center",
            "-annotate",
            "-18+39",
            label,
        ]
    return args


def main() -> None:
    ICON_DIR.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="auraarc-icons-") as tmp:
        tmp_dir = Path(tmp)
        for extension, (label, color) in FORMATS.items():
            source = tmp_dir / f"arch-{extension}-256.png"
            subprocess.run(
                ["convert", *draw_args(extension, label, color), str(source)],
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
