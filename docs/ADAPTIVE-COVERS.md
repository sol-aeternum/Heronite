# Adaptive Covers

Adaptive Covers is an opt-in presentation mode for the console Library grid,
Shelves and Cinema. It does not alter your theme's fixed tile shape or the
existing desktop Cover aspect. Switch Adaptive Covers off to return to those
shapes; your adaptive preferences are retained. Intentional hero, dashboard,
details and other fixed-geometry panels continue to use the theme's art rules.

## Preferences

On the desktop, go to **Settings → Appearance → Adaptive Covers** (also
available in Settings → Console mode, below the theme-in-use). With a
controller, use the sidebar's **Settings → App → Console mode → Covers**.
Enable Adaptive Covers, choose a default cover shape, and expand the system
cover shapes to set per-system preferences.

For an individual game, open **Game Settings → Details → Cover** on the
desktop or **Game Settings → Images** with a controller, and select Adaptive
cover shape. For uninstalled games in console mode, use the game's Manage
or More menu. The game wins, then the system, then the global default. Clear
an override to inherit the next level.

- Portrait: 2:3 cover frame.
- Square: 1:1 cover frame.
- Landscape: 7:5 box-art frame (not the 16:9 banner).
- Original Aspect: the width and height of the selected cover itself.

The initial global preference is Portrait. PlayStation, Game Boy Advance and
Nintendo DS start with Square; Super Nintendo and Nintendo 64 start with
Landscape. These are editable defaults, not assumptions about every game or
region. For example, a Japanese Super Famicom release with a portrait box can
use Original Aspect even when its system prefers Landscape. Emulated system
preferences use the resolved platform ID, independent of the emulator program.
A missing image has a placeholder rather than breaking row geometry.

## Artwork and layout

Adaptive Covers uses the existing box-front cover chain, including local art
and metadata/provider priorities. An explicit Square or Landscape preference
honours a user-selected override for that matching art family first. Already
available optional family covers are fallbacks; background art does not replace
a box front. The fixed cover frames contain the artwork
rather than stretching or cropping it. Original Aspect uses the original
image's dimensions where available. Fixed preferences set the frame, so a
mismatched image can have space around it; Original Aspect fits the frame to
the picture itself. Exceptionally wide art is contained within the viewport.
Dimensions from existing local and downloaded images are read off-thread and
cached with a file-version stamp in a bounded cache (up to 50,000 entries or
16 MiB). The mode learns a remote cover's dimensions
when it is first loaded into view; an unknown image starts with a sensible
platform-shaped placeholder and may reflow the row once it loads.
Metadata and artwork records are not rewritten, and the mode does not fetch additional cover families or trigger a
library rescrape. The original fixed shape paths and their texture IDs remain
available to themes and hero panels.

The adaptive layouts use a common portrait-height row envelope, with covers
resting on the same bottom baseline. Square and wider covers are scaled down
instead of competing with portrait covers for visual area. A continuous
shape-based scale works even for unusual original artwork, with approximate
physical packaging sizes for known emulated systems (see below). The artwork's
aspect ratio is preserved; shorter covers do not stretch to fill the row.

### Relative box scale

A standard DVD-style portrait case is the reference. The shape-based scale
reduces a square to about 78% and a 7:5 landscape to about 64% of the reference
artwork height; it also prevents extremely wide originals from dominating.
Known emulated systems add a conservative area-based cap using representative
retail packaging (approximately 128×128 mm for GB/GBC, 125×125 mm for GBA,
135×125 mm for DS/3DS, 142×125 mm for PlayStation/Dreamcast, 190×127 mm for
SNES/N64, 105×170 mm for Switch, 105×177 mm for PSP, 105×135 mm for Vita,
and 135×171 mm for Blu-ray-style PS3/PS4, relative to a 135×190 mm DVD case).
These are visual scale hints, not exact measurements of every edition or
region. They only reduce the shape-based size, never increase it. PC and
unknown systems use the shape-based scale alone. A game-specific shape or
Original Aspect still controls its proportions, independent of the size hint.

The grid lays out the filtered/sorted sequence in stable, left-aligned rows
using these actual cover sizes. A cover that does not fit starts the next row;
it does not move earlier or later to fill a hole. Up/down navigation selects the cover
in the adjacent row nearest the horizontal centre of the current tile. Page
navigation and scroll reveal use the packed positions. Offscreen artwork is
not decoded merely to lay out the library.

For a standalone test, use a copy of your data directory with
`HERONITE_DATA_DIR=/path/to/test-library`, and run the AppImage directly rather
than replacing your installed Heronite. This keeps test settings and artwork
separate from your real library.

## Synthetic validation library

For a reproducible visual or performance check without using commercial game
art or your own library, create a **new** disposable output directory. The
fixture generator requires Python 3 and Pillow; it refuses to overwrite an
existing directory.

```sh
python3 scripts/adaptive-cover-fixture.py /tmp/heronite-adaptive-fixture --large 5000
HERONITE_DATA_DIR=/tmp/heronite-adaptive-fixture/mixed \
  HERONITE_NO_SINGLE_INSTANCE=1 HERONITE_NO_TRAY=1 HERONITE_NO_ONBOARDING=1 \
  HERONITE_NO_GAMEPAD=1 HERONITE_DISABLE_EXTENSIONS=1 \
  HERONITE_DEBUG_CONSOLE=1 ./Heronite-adaptive-covers-x86_64.AppImage --console
```

The `mixed` library contains thirty invented titles with generated box
fronts, including regional Original Aspect exceptions, valid original and matching square-family artwork
overrides, a missing custom file with metadata fallback, and a missing cover.
All emulated games deliberately share one emulator name. Use `fixed` for
the identical library with Adaptive Covers off, `mixed-panel` for the
right-side hero panel, or `large` for the requested number of games.
The large fixture reuses originals to separate row-packing and virtual
rendering costs from image-download costs.

Use the arrows to navigate (the same directional actions as a controller),
Page Up/Down to reveal other rows, and the Show and Sort chips or Y (Filters)
to change the game order and set. For a scripted controller dispatch, set
`HERONITE_DEBUG_PAD=wait:2000,right,right,down,up,sdown,sup` at startup.
The optional `--large 0` omits the large fixture.
