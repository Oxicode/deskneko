# Third-party notices

`deskneko` contains no third-party code. The cat sounds and the mouse are listed at the end. The sprite art in `assets/` comes from
the classic `oneko` program, which is **public domain**.

## Cat sprites — public domain

The six sheets in `assets/` are 1024×512 sprite sheets (8×4 grid of 128×128 cells).
Every cell is the original 32×32 `oneko` bitmap, enlarged 4× with the xBRZ
filter (only its output is here, none of its code):

| Sheet | `oneko` bitmap set |
|---|---|
| `deskneko-classic.gif` | `bitmaps/neko/` |
| `deskneko-dog.gif` | `bitmaps/dog/` |
| `deskneko-tora.gif` | `bitmaps/tora/` |
| `deskneko-vaporwave.gif` | palette edit of `bitmaps/neko/` |
| `deskneko-pink.gif` | palette edit of `bitmaps/neko/` |
| `deskneko-maia.gif` | recolored redraw of the `bitmaps/neko/` poses |

Authorship of the art:

- **xneko** (1990), written by Masayuki Koba, modified into **oneko** by Tatsuya Kato.
- **dog** bitmaps contributed by John Lerchey.
- **tora** bitmaps added by Kiichiroh Mukose.
- The sprites themselves descend from the **NekoDA** desk accessory (1989) by Kenji Gotoh.

License status — public domain, per the upstream distribution and Debian's packaging:

> The (Japanese) README file, as well as the LSM file originally distributed with
> oneko on sunsite both say that oneko is public domain software.
>
> — `debian/copyright` for `oneko` (`Copyright: 1990 Tatsuya Kato`, `License: public-domain`)

Attribution is not required by that license; it is recorded here for clarity.

## Cat sounds and mouse — MIT

`assets/meow-1.wav`, `meow-2.wav`, `sleep.wav` and `wake.wav` are sounds of the
Neko pet from
[Adrianotiger/desktopPet](https://github.com/Adrianotiger/desktopPet)
(`Pets/neko/animations.xml`), normalized and converted from MP3 to 16 kHz mono WAV.

`assets/mouse.gif` holds the three mouse frames of the same file, plus their
mirror image, enlarged the same way. That pet credits its sprites to [webneko.net](https://webneko.net/).

```text
MIT License

Copyright (c) [2016] [Adriano Petrucci]

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
