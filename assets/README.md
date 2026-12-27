# Sprite sheets

Six spritesheets, each **1024×512** — a static GIF with an 8×4 grid of 128×128 cells
and a transparent background. They are the original 256×128 sheets (32×32 cells)
enlarged 4× with [xBRZ](https://sourceforge.net/projects/xbrz/); the app scales
them down to the monitor's DPI. Frame 0 of the GIF holds the whole sheet; the cells
are indexed by animation in `../src/sprites.rs`.

| File | Skin |
|---|---|
| `deskneko-classic.gif` | classic |
| `deskneko-dog.gif` | dog |
| `deskneko-tora.gif` | tora |
| `deskneko-maia.gif` | maia |
| `deskneko-vaporwave.gif` | vaporwave |
| `deskneko-pink.gif` | pink |

`mouse.gif` (384×256, enlarged the same way) is the mouse the cat chases: 3 frames running left, 3 running
right. Unlike the sheets above it is MIT, see the notices.

The art is **public domain**, taken from the original `oneko` program — see
`../THIRD_PARTY_NOTICES.md` for the full provenance. Free to use, modify and
redistribute, for educational or personal projects included.
