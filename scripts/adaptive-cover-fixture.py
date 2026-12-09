#!/usr/bin/env python3
"""Synthetic, isolated sample libraries; no existing game art or games used.

python3 scripts/adaptive-cover-fixture.py OUTPUT_DIR --large 5000
Needs Pillow. New data roots are siblings of their app config/cache roots.
"""
from pathlib import Path
import argparse
import json
from PIL import Image, ImageDraw, ImageFont

PARSER = argparse.ArgumentParser(description=__doc__)
PARSER.add_argument("out", type=Path, help="New directory for synthetic data and adjacent app-state roots")
PARSER.add_argument("--large", type=int, default=5000)
ARGS = PARSER.parse_args()
OUT = ARGS.out.resolve()
if ARGS.large < 0:
    PARSER.error("--large must be nonnegative")
# Always create a new output directory. Refuse to overwrite existing files,
# including a real Heronite profile or a prior fixture.
if OUT.exists():
    PARSER.error(f"Output already exists: {OUT}; choose a new fixture directory")
OUT.mkdir(parents=True)
# (title, platform id, label, rom extension, shape(w,h), preference override, palette)
# Override(s) intentionally include OriginalAspect on a platform usually square/landscape.
GAMES = [
    ("Aster Rift", None, "STEAM / PORTRAIT", None, (400,600), None, ("#2a3b75","#7a65a5","#ffe0a8")),
    ("Azure Echoes", "sony_playstation", "PLAYSTATION / SQUARE", "chd", (512,512), None, ("#233f60","#247b9d","#b5ffdd")),
    ("Blazing Dunes", "nintendo_super_nes", "SNES / LANDSCAPE", "sfc", (640,480), None, ("#603826","#b5642b","#ffd19a")),
    ("Celestial Circuit", "nintendo_gameboyadvance", "GBA / SQUARE", "gba", (512,512), None, ("#244339","#367b58","#deef95")),
    ("Chronicle of Glass", None, "PC / PORTRAIT", None, (400,600), None, ("#203d50","#5d748f","#cbe7ef")),
    ("Copper Comet", "nintendo_64", "N64 / LANDSCAPE", "z64", (640,480), None, ("#653a31","#af7652","#ffe1aa")),
    ("Dawn at Horizon", "nintendo_ds", "NINTENDO DS / SQUARE", "nds", (512,512), None, ("#402e55","#88679f","#eed6e8")),
    ("Ember Valley (JP)", "nintendo_super_nes", "SUPER FAMICOM / ORIGINAL", "sfc", (330,600), "originalAspect", ("#533144","#b55d79","#fce0ca")),
    ("Emerald Sky", "nintendo_64", "N64 / ORIGINAL", "z64", (700,440), "originalAspect", ("#294648","#168c9b","#cefff4")),
    ("Fable in Rain", None, "PC / PORTRAIT", None, (400,600), None, ("#472f59","#834e8e","#f9dab5")),
    ("Ghost Tide", "sony_playstation", "PLAYSTATION / SQUARE", "chd", (512,512), None, ("#332e56","#5c72b0","#f5c5ea")),
    ("Glass Labyrinth", "other", "SNES / RESOLVED FROM RECORD", "sfc", (640,480), None, ("#454c33","#97994f","#f2ebbc")),
    ("Harbour Light", "nintendo_gameboyadvance", "GBA / ORIGINAL", "gba", (530,600), "originalAspect", ("#244357","#4ca995","#fff2c2")),
    ("Hidden Atlas", None, "PC / ORIGINAL", None, (700,450), "originalAspect", ("#654325","#ca9158","#ffebc4")),
    ("Into the Aurora", None, "PC / PORTRAIT", None, (400,600), None, ("#1d4955","#557991","#ddf1f1")),
    ("Jade Odyssey", "nintendo_ds", "NINTENDO DS / SQUARE", "nds", (512,512), None, ("#3c4029","#709660","#f5e9af")),
    ("Kite Runner", "nintendo_super_nes", "SNES / LANDSCAPE", "sfc", (640,480), None, ("#734b29","#c07832","#ffe3a5")),
    ("Lost Cartridge", "nintendo_64", "N64 / MISSING ART", "z64", None, "originalAspect", None),
    ("Mirage Signal", "sony_playstation", "PLAYSTATION / SQUARE", "chd", (512,512), None, ("#694052","#b76083","#ffebdb")),
    ("Moonbound", None, "PC / GAME OVERRIDE", None, (512,512), "square", ("#354771","#706cac","#bff2f0")),
    ("Nebula Relay", "nintendo_gameboyadvance", "GBA / SQUARE", "gba", (512,512), None, ("#344c36","#2c8763","#edf0ad")),
    ("Obsidian Trail", "nintendo_ds", "NINTENDO DS / SQUARE", "nds", (512,512), None, ("#493542","#a96669","#fff1ca")),
    ("Paper Kingdom", "nintendo_super_nes", "SNES / LANDSCAPE", "sfc", (640,480), None, ("#5d453a","#ad8863","#fff0b7")),
    ("Quiet Meteors", None, "PC / PORTRAIT", None, (400,600), None, ("#28315a","#7864bb","#f4e8a9")),
    ("River of Stars", "sony_playstation", "PS1 / ORIGINAL OVERRIDE", "chd", (420,560), "originalAspect", ("#3a3059","#977aad","#d4ffe3")),
    ("Snowbound City", "nintendo_64", "N64 / LANDSCAPE", "z64", (640,480), None, ("#35526a","#74a7c8","#ebf4fc")),
    ("Terracotta Skies", None, "PC / PORTRAIT", None, (400,600), None, ("#6d423c","#c07574","#ffd2ac")),
    ("Violet Terminal", "nintendo_ds", "NINTENDO DS / SQUARE", "nds", (512,512), None, ("#463b58","#8169a7","#f0dffe")),
    ("Winds of Vesper", "nintendo_super_nes", "SNES / LANDSCAPE", "sfc", (640,480), None, ("#285258","#47a8a5","#d7f9ec")),
    ("Zenith Passage", None, "PC / PORTRAIT", None, (400,600), None, ("#4e365b","#8d6189","#e5dbee")),
]
PLATFORMS = {
 "sony_playstation": "PlayStation", "nintendo_super_nes": "Super Nintendo Entertainment System",
 "nintendo_64": "Nintendo 64", "nintendo_gameboyadvance": "Game Boy Advance",
 "nintendo_ds": "Nintendo DS", "other": "Super Nintendo Entertainment System"
}
FONTS = Path("/usr/share/fonts/truetype/dejavu")
FONT = FONTS / "DejaVuSans.ttf"
BOLD = FONTS / "DejaVuSans-Bold.ttf"
MONO = FONTS / "DejaVuSansMono.ttf"

def font(p, size):
    return ImageFont.truetype(str(p), int(size))

def box(title, label, dims, palette, target, seed):
    """Distinct vector-esque box front with edge markings to detect crop/stretch.
    Looks like artwork, but every element generated here."""
    w, h = dims
    im = Image.new("RGB", dims)
    d = ImageDraw.Draw(im)
    c0, c1, accent = (tuple(bytes.fromhex(c[1:])) for c in palette)
    for y in range(h):
        t = y/(h-1)
        col = tuple(round(c0[i]*(1-t)+c1[i]*t) for i in range(3))
        d.line((0,y,w,y), fill=col)
    s = min(dims)
    margin = round(s*.035)
    d.rectangle((margin,margin,w-margin-1,h-margin-1), outline=accent, width=max(2,round(s*.007)))
    # Concentric circles deliberately remain circular if art is fitted correctly.
    cy = h*.52
    cx = w*.5
    for f in (.22,.29,.36):
        r = s*f
        d.ellipse((cx-r,cy-r,cx+r,cy+r), outline=accent, width=max(1,round(s*.004)))
    # Celestial landscape silhouettes, varied but original.
    d.ellipse((cx-s*.13,cy-s*.18,cx+s*.13,cy+s*.08), fill=accent)
    d.polygon([(margin,h*.69),(w*.24,h*.49),(w*.40,h*.62),(w*.59,h*.44),(w-margin,h*.75),(w-margin,h*.82),(margin,h*.82)], fill=c0)
    for k in range(9):
        x = margin + (w-2*margin)*((k*71+seed*17)%100)/100
        y = h*.30 + h*.18*((k*41+seed*3)%100)/100
        rr = max(1,s*.004)
        d.ellipse((x-rr,y-rr,x+rr,y+rr), fill=accent)
    f = font(BOLD,s*.082)
    words = title.upper().split()
    lines, cur = [], ""
    for word in words:
        trial = f"{cur} {word}".strip()
        if cur and d.textlength(trial,font=f) > w-2*margin-s*.08:
            lines.append(cur); cur=word
        else: cur=trial
    if cur: lines.append(cur)
    y = margin + s*.047
    for line in lines:
        d.text((w*.5,y), line, fill=accent,font=f,anchor="mt",stroke_width=0)
        y += s*.105
    mf = font(MONO, max(12,s*.027))
    lab = label.split(" / ")
    d.text((margin+s*.02,h-margin-s*.075),lab[0],fill=accent,font=mf,anchor="lb")
    d.text((margin+s*.02,h-margin-s*.024),f"{w}x{h}",fill=accent,font=mf,anchor="lb")
    d.text((w-margin-s*.02,h-margin-s*.024),lab[-1].split(" ")[:1][0],fill=accent,font=mf,anchor="rb")
    # high-contrast corner crosses are intentional crop test markers
    for x,y in [(margin,margin),(w-margin-1,margin),(margin,h-margin-1),(w-margin-1,h-margin-1)]:
        r=s*.013
        d.line((x-r,y,x+r,y),fill=accent,width=2);d.line((x,y-r,x,y+r),fill=accent,width=2)
    target.parent.mkdir(parents=True,exist_ok=True)
    im.save(target, optimize=True)

def json_file(root, rel, data):
    p=root / rel; p.parent.mkdir(parents=True,exist_ok=True)
    p.write_text(json.dumps(data,indent=2)+"\n")

def fixture(name, n, adaptive, panel="title"):
    root = OUT / name
    root.mkdir(parents=True,exist_ok=True)
    app_cfg = OUT / f"{name}.heronite" / "config"
    app_cfg.mkdir(parents=True,exist_ok=True)
    pref, meta, metadata, art, entries, fav = {}, {}, {}, {}, [], []
    for i in range(n):
        base=i%len(GAMES)
        title, system, label, ext, dims, override, palette = GAMES[base]
        app=f"fixture-{i+1:05d}"
        if i>=len(GAMES): title += f" {i+1:05d}"
        # Every installed executable is harmless /bin/true. ROM placeholders have
        # no actual ROM data. Odd installed flags exercise filters.
        installed=i%5!=4 and base!=0
        # The existing sideload-import cover finder treats empty raw art fields
        # as unfetched. The placeholder sentinel avoids irrelevant network lookups;
        # the metadata/local-art chain above it still supplies our originals.
        entry={"runner":"sideload","app_name":app,"title":title,"is_installed":installed,"art_square":"fallback",
               "is_linux_native":True,"install":{"executable":"/bin/true" if installed else str(root / "not-installed"),"platform":"linux","is_dlc":False}}
        entries.append(entry)
        if i%7==2: fav.append({"appName":app,"title":title})
        m={"appName":app,"runner":"sideload","title":title,
           "source":"emulator" if system else ("steam" if base==0 else "manual"),
           "launchKind":"emulator" if system else ("steam-uri" if base==0 else "executable"),
           "remappedExecutable":entry["install"]["executable"],"playniteId":app}
        if system:
            rom=root / "test-roms" / f"{app}.{ext}"
            if installed:
                rom.parent.mkdir(parents=True,exist_ok=True)
                rom.write_text("Synthetic fixture. No ROM data.\n")
            # All systems deliberately use same emulator name/id (different
            # platform ids), as a regression test for emulator-based lookup.
            m.update({"emulatorName":"RetroArch","emulatorId":"fixture-emulator",
                      "emulatorProfileId":f"fixture-{system}","platformId":system,
                      "roms":[{"name":title,"path":str(rom)}]})
        meta[app]=m
        md={"appName":app,"runner":"sideload","title":title,
            "description":"Synthetic Adaptive Covers fixture; original artwork created locally, no commercial game assets.",
            "releaseDate":"1998-06-01" if system else "2024-06-01",
            "platforms":[PLATFORMS[system] if system else "Linux"],
            "genres":[["Adventure","Action","Puzzle","Platformer"][base%4]],
            "fetchedAt":"2026-01-01T00:00:00Z","fieldSources":{"cover":"launchbox"}}
        if n > len(GAMES):
            # Keep mixed systems interleaved in the large A–Z view.
            md["sortName"] = f"{i+1:06d} {title}"
        if dims is not None:
            # Images shared between repeated games in the large library, testing
            # packing/filter complexity separately from image downloads.
            path=root / "local_library" / "metadata-art" / f"{base+1:02d}.png"
            if not path.exists(): box(GAMES[base][0],label,dims,palette,path,base)
            md["coverUrl"]=f"localart://metadata-art/{base+1:02d}.png"
            if base==8: # local art override wins over metadata
                cover=root / "local_library" / "art" / "override-emerald.png"
                if not cover.exists():
                    box(GAMES[base][0],"N64 / ORIGINAL OVERRIDE",(720,470),palette,cover,base)
                art[f"sideload:{app}"]={"coverUrl":"localart://art/override-emerald.png"}
        if base==19: # explicitly chosen square-family artwork wins over metadata
            square=root / "local_library" / "art" / "override-moonbound-square.png"
            if not square.exists():
                box("Moonbound", "MANUAL / SQUARE OVERRIDE", (500,500), ("#5e273d","#a3655a","#ffebc4"), square, base)
            art[f"sideload:{app}"]={"coverSquareUrl":"localart://art/override-moonbound-square.png"}
        if base==24: # missing custom art must fall back to metadata
            art[f"sideload:{app}"]={"coverUrl":"localart://art/missing-file.png"}
        if override is not None: pref[f"sideload_{app}"]=override
        metadata[f"sideload:{app}"]=md
    json_file(root,"sideload_apps/library.json",{"games":entries})
    json_file(root,"local_library/library.json",{"games":meta})
    json_file(root,"local_library/metadata.json",{"games":metadata})
    json_file(root,"local_library/art.json",{"games":art})
    json_file(root,"local_library/emulators.json",{"emulators":[{"id":"fixture-emulator","name":"RetroArch","definitionId":"custom","launchKind":"native","executable":"/bin/true","profiles":[{"id":f"fixture-{platform}","platformId":platform,"platformName":label,"name":label,"arguments":"{ImagePath}"} for platform,label in PLATFORMS.items()]}]})
    json_file(root,"store/config.json",{"language":"en","games":{"favourites":fav},"settings":{}})
    json_file(root,"local_library/settings.json",{"readSteamLibrary":False,"metadata":{"coverAspect":"steam","autoFillMissing":False,"downloadImages":False,"steamTags":False,"howLongToBeat":False},"adaptiveCovers":{"enabled":adaptive,"global":"portrait","systems":{"sony_playstation":"square","nintendo_gameboyadvance":"square","nintendo_ds":"square","nintendo_super_nes":"landscape","nintendo_64":"landscape"},"games":pref}})
    # Custom fixture console theme; only test data has these settings.
    json_file(app_cfg,"console.json",{"fullscreen":False,"basedOn":"adaptive-test","keptFilters":{"sort":0,"show":0},"theme":{"id":"adaptive-test","name":"Adaptive test","tabs":[{"name":"Library","layout":"grid","source":"all"}],"tiles":{"shape":"portrait","size":"m","titles":"always","focus":"ring","badges":"running"},"layouts":{"gridPanel":panel,"jumpLetters":False},"background":{"source":"solid","silhouette":False}}})
    print(f"{name}: {n:,} games, {len(pref):,} explicit game overrides, {len(art):,} artwork overrides")

fixture("mixed",len(GAMES),True)
fixture("fixed",len(GAMES),False)
fixture("mixed-panel",len(GAMES),True,"right")
if ARGS.large>0: fixture("large",ARGS.large,True)
