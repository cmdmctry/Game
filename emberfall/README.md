# EMBERFALL

A native first-person voxel survival game written in **Python + pygame** (runs on
Windows, macOS, Linux). Rebuilt from scratch from the original HTML prototype:
chunked procedural world, lighting, crafting, a 7-stage quest chain, hostile mobs,
a boss fight, and **working LAN multiplayer**.

## Requirements

- Python 3.10+
- `pip install pygame numpy`

## Run

```bash
cd emberfall
python game.py
```

On Windows you can double-click `game.py` (after installing Python + deps), or
build an .exe with `pyinstaller --onefile game.py`.

## Controls

| Key            | Action                          |
|----------------|---------------------------------|
| Mouse          | Look (click to lock pointer)    |
| WASD           | Move                            |
| Space / Shift  | Jump / Sprint                   |
| Left click     | Mine block                      |
| Right click    | Place block                     |
| 1–9            | Select hotbar slot              |
| E              | Inventory & crafting            |
| C              | Craft menu                      |
| T              | Chat (multiplayer)              |
| Esc            | Pause / settings                |

## Multiplayer (LAN)

Host: from the title screen choose **Host Game** — an UDP port (default 47112)
opens and the LAN address is shown. Join: choose **Join Game** and type the
host's IP. The host is authoritative: clients send input snapshots and dig/place
actions; the server validates reach/adjacency (anti-cheat), applies them, and
broadcasts sequenced state plus batched block diffs. Late joiners receive the
world seed and full diff history. Peers time out silently; sockets are
non-blocking so network stalls never freeze the frame loop.

## Architecture

```
emberfall/
  game.py             main loop, state machine, HUD, day/night cycle
  ember/
    world.py          chunked voxel storage, terrain gen, light propagation
    blocks.py         block/item registry (validated at import)
    render.py         optimized fake-3D raycast terrain renderer
    player.py         physics, collision, mining/placement
    mobs.py           Hollow stalkers + Hollow King boss AI
    inventory.py      36-slot inventory w/ conservation-checked ops
    crafting.py       recipes, furnace smelting, quest chain
    net.py            authoritative-host UDP multiplayer protocol
    audio.py          procedural SFX/music (no asset files)
    saves.py          atomic versioned saves; corrupt files can't block boot
    settings.py       persisted settings (render_scale, FOV, volume...)
  tests/smoke_test.py headless test suite (10 tests)
```

## Performance notes

- Terrain generation is fully vectorized (~1.5 s for the starting area).
- The renderer works at a configurable internal resolution (`render_scale`)
  and upscales smoothly; slab cache keyed by camera position + world revision
  avoids re-marching unchanged columns.
- Mesh/lighting work uses spatial bucketing and per-frame budgets.

## Tests

```bash
python tests/smoke_test.py   # 10 PASS expected, no display required
```

## Building a native executable

PyInstaller freezes the game into a standalone app (no Python needed to run it).
Build it **on the OS you want to run it on** (exe → Windows, binary → Linux):

```bash
pip install pyinstaller
pyinstaller --clean --noconfirm --windowed --name EMBERFALL \
            --onedir --collect-submodules ember game.py
```

Output: `dist/EMBERFALL/` — launch with `EMBERFALL.exe` (Windows) or `./EMBERFALL` (Linux).
On Windows you can just double-click `build_exe.bat`.

Notes:
- `--onedir` is used deliberately: it starts faster than `--onefile` and antivirus
  flags one-file pygame builds less often. Zip the whole folder to share.
- Saves/settings live in `%APPDATA%\Emberfall` (Windows), `~/Library/Application Support/Emberfall`
  (macOS), or `~/.local/share/emberfall` (Linux) — they survive rebuilds/upgrades.
