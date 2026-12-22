#!/usr/bin/env python3
"""Regenerate the checked-in Linux app icon from the README logo."""

from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "assets/icons"


def generate():
    OUTPUT.mkdir(parents=True, exist_ok=True)
    subprocess.run([
        "rsvg-convert", "--width", "256", "--height", "256",
        "--output", str(OUTPUT / "pomoterra.png"), str(ROOT / ".github/assets/logo.svg"),
    ], check=True)


if __name__ == "__main__":
    generate()
