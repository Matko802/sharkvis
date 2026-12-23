# Configuration

Config is looked up in `$SHARKVIS_CONFIG`, then
`~/.config/sharkvis/config.jsonc`, then `./config.jsonc`. Settings changed in the
panel save automatically when you close it.

## Example

```jsonc
{
    "general": {
        "bars": 0,
        "bar_width": 2,
        "bar_spacing": 1,
        "framerate": 60,
        "sensitivity": 100,
        "autosens": true,
        "lower_cutoff_freq": 50,
        "higher_cutoff_freq": 8000
    },
    "smoothing": {
        "noise_reduction": 0.20,
        "wave_smoothing": 0.50
    },
    "input": {
        "method": "pulse",
        "source": "auto",
        "sample_rate": 48000,
        "channels": 2
    },
    "color": {
        "color_mode": "24bit",
        "gradient_low": "ffffff",
        "gradient_high": "ffffff",
        "colors": "",
        "gradient": 100
    },
    "visualizer": {
        "mode": "lyrics",
        "scroll_anim": "left",
        "text_align": "center",
        "text_size": 1,
        "text_style": "regular",
        "offset_ms": 0,
        "chars": "▁▂▃▄▅▆▇█",
        "charset_fade": 0
    },
    "lyrics": {
        "folder": "~/Music",
        "lyrics_anim": "apple",
        "prefer_word_synced": true,
        "provider_order": [
            "lyprio", "betterlyrics", "lrcred", "unison", "lrclib", "kugou",
            "paxsenix", "limusic", "simpmusic", "musixmatch", "youtube"
        ]
    },
    "mpris": {
        "players": "firefox,spotify"
    }
}
```

## General

| Key | Notes |
|-----|-------|
| `bars` | `0` means auto from width |
| `framerate` | Frames per second |
| `sensitivity` / `autosens` | Manual level, or let it ride the volume itself |
| `lower_cutoff_freq` / `higher_cutoff_freq` | Frequency window in Hz |
| `noise_reduction` | Smoothing amount |
| `wave_smoothing` | Wave trace calmness, `0` raw up to `0.95`, same feel on any framerate |
| `source` | PulseAudio source, `auto` follows the default monitor |
| `channels` | `1` mono, `2` stereo (left/right react separately) |

## Color

| Key | Notes |
|-----|-------|
| `color_mode` | `"24bit"` or `"256"` |
| `gradient_low` / `gradient_high` | Hex colors, low end to high end |
| `gradient` | How many distinct colors the blend may use, `1`–`256` (custom and `mpris`; hidden and fixed at `2` in `jefetch` mode) |
| `colors` | Source of the gradient ends: `""`/`"custom"`, `"jefetch"`, or `"mpris"` |

`colors` picks where the gradient ends come from at runtime:

- custom (default): always `gradient_low` / `gradient_high`.
- `jefetch`: follow the pair
  [jefetch](https://github.com/Matko802/jefetch) publishes to
  `$XDG_RUNTIME_DIR/sharkvis/logo_colors` — the first and last colors of
  its own logo, not whatever scheme it is currently following. When the
  file is absent, sharkvis uses the same pair built in (`34` / `36`), so
  jefetch does not need to be running. This mode always renders just
  those two colors with no blend, and the settings panel hides the
  `gradient` row while it is selected. Switching to `custom` or `mpris`
  and back returns to the same jefetch pair. While this mode is active
  jefetch leaves its own logo in its normal theme colors, so only the
  sharkvis visualizer picks up the pair.
- `mpris`: gradient ends derived from the playing track's album cover
  (the active MPRIS player's `mpris:artUrl`, fetched to
  `~/.cache/sharkvis/covers/`). The theme follows the terminal
  background (queried with OSC 11 at startup, falling back to
  `COLORFGBG`, and to dark when neither is available): dark terminals
  get a dark Material scheme with light accents and light terminals get
  a light scheme with dark accents, so the bars stay visible on either.
  When `shark-colors` (sharkshell's Material You color engine) is on
  `PATH`, sharkvis uses its automatic scheme and takes `primary` /
  `primaryContainer` as the two ends, so colored covers get a coherent
  Material tonal ramp and black & white covers get a neutral gray ramp.
  Without it, sharkvis falls back to built-in hue extraction, with the
  darkest and lightest cover shades as a black & white ramp for
  colorless covers. Unreadable art is retried instead of being
  remembered as missing. Whenever playback is paused or stopped, or
  there is no usable cover (no art URL, or an image that yields no
  colors), it uses the jefetch colors — the published pair or the
  built-in pair when jefetch is not running — with no blend. Switching
  to a track without art, or pausing, drops back to those fallback
  colors instead of the previous cover's.

Gradient ends may also be palette indexes like `38;5;196`. Pairs of
indexes ramp across the 256-color palette between the two ends (per
`gradient`), instead of stepping straight from one color to the other.
This applies to custom and `mpris` sources; in `256` mode intermediate
bars step through palette entries, in `24bit` they blend in truecolor.
`jefetch` mode always uses exactly two colors.

## Visualizer

`mode` is one of `bars`, `wave`, `oscilloscope`, `lyrics`. Switch it
live in the panel with `g`. (`text` still works in old configs as an
alias for `lyrics`.)

`lyrics` renders the current lyric line in big block letters at a
fixed brightness — it is not audio-visualized, but the audio pipeline
still captures audio, runs the DSP, and publishes live audio levels so
jefetch keeps reacting while lyrics are shown. Each line runs its own
gradient from `gradient_low` (left) to `gradient_high` (right).

| Key | Notes |
|-----|-------|
| `chars` | Glyph ramp, low to high, shared by every mode: bar symbols, wave amplitude and oscilloscope trace cells, big lyric fill from bottom to top, and loading indicators (tools like jefetch mimic these with `chars=sharkvis`) |
| `charset_fade` | `0`–`100`, default `0`. Controls how strongly the glyph ramp removes low-end glyphs from the left toward the highest glyph on the right for bars and lyrics; wave mirrors that ramp from both horizontal sides inward (highest glyph at the sides, normal ramp at the center), and oscilloscope mirrors it inward from all four sides |
| `text_align` | `"left"` or `"center"` |
| `text_size` | `1`–`5` scales the letters, `0` means auto fit. An explicit size keeps its scale and slides the visible window with the currently sung word when taller or wider than the screen |
| `text_style` | `"regular"` block letters (default) or `"vim"` plain terminal text with a typewriter effect and fake vim UI. Legacy `"big ahh"`/`"normal"` map to `"regular"` and `"small"` maps to `"vim"` |

`scroll_anim` controls how lyric lines scroll: `left` (default) slides
horizontally, `top` slides vertically upward, and `instant` switches lines
without the slide transition. It only affects lyrics; the settings panel
always slides open and closed from the left. Switch it in settings with
the `scroll animation` row.

In settings, the `charset` row appears under Layout in every mode and
cycles built-in presets (`blocks`, `half`, `shades`, `braille`,
`ascii`, `quarters`, `braille-dots`, `ticks`, `circles`, `squares`,
`ascii-dense`, `stars`) with ←/→. Press Enter (or click its right side) to open
the built-in charset editor: type to insert symbols, use ←/→/Home/End and
Backspace/Delete to edit (up to 64 characters), then Enter to save or
Esc to cancel. Saving an empty charset restores the default blocks.
The `charset fade` slider beneath it controls how much the charset ramp
converges from the full low-to-high range on the left to only the highest
glyph on the right. Wave uses the same ramp mirrored inward from both
horizontal sides, and oscilloscope mirrors it inward from all four sides.
At `0` every mode keeps its normal glyphs; raising the slider removes the
lower glyphs until only the highest glyph remains at the faded edges or right side.
The settings panel always slides open and closed from the left with a
short eased animation.
The Audio section only appears in modes that visualize audio (`bars`,
`wave`, `oscilloscope`), though audio keeps running in lyrics mode for
jefetch.

Anything outside the built-in Latin set renders through embedded GNU
Unifont bitmaps (CJK, Hangul, kana, Cyrillic, Greek, …) at their native
16×16 cell without downscaling in big mode. Accented Latin folds to its
base letter (`é` → `E`).

While lyrics load, lyrics mode shows an 8-box cycling ring, the current
loading status (which provider or fallback step is being tried) and a
progress bar with the step count. Songs with no lyrics anywhere show a
dimmed `No Lyrics` line instead.

With `"regular"` text, when the displayed lyric line changes, the
previous line slides out while the new line slides in with smoothstep
easing over 320 ms: `scroll_anim: "left"` scrolls horizontally left,
`"top"` scrolls vertically upward, and `"instant"` switches lines
without that animation. `lyrics_anim` controls the word-synced lyric
animation style: `apple` (default heavy-word lift, pulse, and glow with
wipe), `braccato` (syllable swipe, wave lift, wobble shift, and long-word
glow), `expressive` (per-glyph wipe, wobble, nudge, and glow), `pixels`
(pixelated particle assembly for the active word, with upcoming words
dim), `simple` (wipe only), and `none` (no word animation).
It only applies to lines with word-level timing and can be cycled in
settings with the `lyrics animation` row. In `"regular"` text, empty
placeholder and `No Lyrics` rows do not animate.

`"vim"` text types lyric lines into a Helix-style buffer layout:
right-aligned absolute line-number gutter that counts `1`, `2`, `3` in
order with the active line numbered as its real line, and a bottom status
bar with mode (`INS`/`NOR`/`SEL`), `lyrics.txt`, `[+]`, `1 sel`, cursor
line/column, and provider. Lines are typed fast at the real terminal cursor
with variable delays (pauses on spaces, punctuation, and occasional
hesitations). When the lyric line changes, the previous line stays in the
buffer and the new line is typed below it; nothing is ever deleted, and the
view scrolls to keep the cursor line visible. When word-level timing is
available, words are typed when they become active so the line appears word
by word in sync with the regular lyrics timing. Each beat pulse on the audio
swaps the mode `INS` → `NOR` → `SEL` and swaps both the typed text and status
bar colors. `SEL` highlights the active line in reverse video. `"vim"` mode
does not use the big-letter slide or word-sync animations. The settings row
cycles `Regular` and `Vim`.

## Lyrics

Local `.lrc` files under `folder` win first (fuzzy matched on artist
plus title). Then configured providers are tried strictly in the
`provider_order` from settings, including YouTube subtitles/lyrics via
`yt-dlp` (from the player URL when available, else a duration-guarded
search), alongside [lrclib.net](https://lrclib.net),
[Musixmatch](https://www.musixmatch.com), and the rest of the Metrolist
provider set. The first provider in that order returning usable lyrics
wins; later providers never override an earlier match based on timing
quality. `prefer_word_synced` controls word-level display and animation
when the winning lyrics have word timing. Every provider, including
`youtube`, can be reordered freely from position 1 to 11 in settings,
and position 1 is always most preferred.

LRCLIB search uses the raw title, optional artist, optional album, and
integer-second track duration; candidates are filtered for title,
variants, artist, duration, and non-instrumental lyrics, then ranked like
Metrolist. A valid `lyricsfile` is read only when `hasWordSync` is true;
invalid or empty Lyricsfile data falls through to that candidate's
line-synced LRC and then plain lyrics. In `AUTO` mode `lrcred` and
`lrclib` make a single attempt; the stripped-title, album-less retry is
used only outside that single-attempt path.

Lyrics mode shows the winning provider in the bottom-right corner.
The label and the provider rows in the settings panel use each provider's
brand color; no provider falls back to grey.

Results cache per track in `~/.cache/sharkvis/lyrics/` along with the
winning provider. The lyrics cache is capped at 1 GB; when it grows past
the limit, the oldest entries are deleted until at most half the limit
remains. Tracks with no
lyrics anywhere are remembered for 7 days (no spinner, no refetch); `r`
forces a fresh check.

| Key | Notes |
|-----|-------|
| `folder` | Where your local `.lrc` files live |
| `lyrics_anim` | Word-synced animation style: `apple` (default), `braccato`, `expressive`, `pixels`, `simple`, or `none` |
| `prefer_word_synced` | Enable word-level display and animation when lyrics include word timing (default `true`) |
| `provider_order` | Ordered list of lyric providers, most preferred first. Default: `lyprio`, `betterlyrics`, `lrcred`, `unison`, `lrclib`, `kugou`, `paxsenix`, `limusic`, `simpmusic`, `musixmatch`, `youtube`. Missing providers are appended in that canonical order. All 11 providers, including `youtube`, can be reordered freely from position 1 to 11. In settings, expand the `lyrics order` row with Enter or a click to show provider rows, reorder them with ←/→, then collapse the row again with Enter, a click, or ← |
| `offset_ms` | Nudge sync, `-10000`–`10000` |
| `players` | Whitelist MPRIS players, first playing match wins (`playerctld` preferred). Empty means any |

Lyrics-mode keys: `s` manual search
(`Artist - Title`), `l` cycle media player, `r` force lyric reload,
`c` left/center align, `a` follow on/off,
`+`/`-` nudge sync ±500ms, `0` reset sync.

## Live state file

While running in an audio mode (`bars`, `wave`, `oscilloscope`),
sharkvis publishes color, levels and gradients ~20x
per second to `$XDG_RUNTIME_DIR/sharkvis/state` (fallback
`/tmp/sharkvis-$UID.state`) so tools like
[jefetch](https://github.com/Matko802/jefetch) follow instantly:

```text
color=#ff8800 energy=0.42 beat=1.00 color_low=#ffff00 color_high=#ff0000 bass=0.60 left=0.40 right=0.45 gradient=100 started=1757917315000 pid=1234
```

Each instance also writes its own `state-<pid>` file next to it, stamped
with `started=` (when it was opened) and `pid=`. With several sessions
running, consumers follow only the newest one and ignore older ones.

Files older than ~1s are stale. Session files are removed on exit (and
stale leftovers from crashed runs are dropped at startup), so consumers
never show frozen colors from a dead instance. Set `SHARKVIS_NO_STATE=1`
to disable. Note: the monitor sees audio only — no song titles or
metadata.

## CLI Overrides

| Flag | What it does |
|------|--------------|
| `-p <path>` | Use this config file |
| `--raw` | Print bar levels to stdout instead of drawing |
| `--bars <n>` | Bar count for `--raw` |
| `--fps <n>` | Framerate for `--raw` |
| `--raw-mode <mode>` | `bars`, `wave` or `oscilloscope` for `--raw` |
| `-h` | Print help |
| `-v` | Print version |
