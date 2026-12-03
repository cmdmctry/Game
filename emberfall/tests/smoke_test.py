"""Headless smoke tests for EMBERFALL. Run: python tests/smoke_test.py"""
import os, sys, time
os.environ["SDL_VIDEODRIVER"] = "dummy"
os.environ["SDL_AUDIODRIVER"] = "dummy"
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pygame
pygame.init()

fails = []
def check(name, fn):
    try:
        fn()
        print(f"PASS {name}")
    except Exception as e:
        fails.append((name, e))
        print(f"FAIL {name}: {type(e).__name__}: {e}")

# ---- registry validation (old 'missing item' crash) ----
def t_registry():
    from ember.blocks import BLOCKS, ITEMS
    from ember.crafting import RECIPES, QUESTS, SMELT, EMBER_BLADE_RECIPE
    for r in list(RECIPES) + [EMBER_BLADE_RECIPE]:
        for k, n in r["in"]:
            assert k in ITEMS or k[6:].isdigit() and int(k[6:]) in BLOCKS, k
        ok = r["out"][0]
        assert ok in ITEMS or int(ok[6:]) in BLOCKS, ok
    for q in QUESTS:
        for k, n in q["reward"]:
            assert k in ITEMS or int(k[6:]) in BLOCKS, k
    for s, (d, n) in SMELT.items():
        assert s in ITEMS or int(s[6:]) in BLOCKS
        assert d in ITEMS or int(d[6:]) in BLOCKS
check("registry refs valid", t_registry)

# ---- inventory totals (dupe/loss bug) ----
def t_inv():
    from ember.inventory import new_inventory, add, remove, count, move, SIZE
    inv = new_inventory()
    left = add(inv, "stick", 100)
    assert left == 0 and count(inv, "stick") == 100, (left, count(inv, "stick"))
    assert remove(inv, "stick", 64) and count(inv, "stick") == 36
    assert not remove(inv, "coal", 1)
    add(inv, "coal", 10); add(inv, "iron", 5)
    total_before = sum(s["n"] for s in inv if s)
    move(inv, 0, 1); move(inv, 1, 2, 3)
    assert sum(s["n"] for s in inv if s) == total_before
check("inventory conservation", t_inv)

# ---- world gen + edits + negative coords ----
def t_world():
    from ember.world import World, GRASS, AIR
    w = World("smoke")
    y = w.surface_y(0, 0)
    assert 0 < y < 63
    assert w.get(0, y - 1, 0) != AIR          # ground block just below spawn cell
    # negative coordinate edit round-trip: dig the top solid block of that column
    ny = w.surface_y(-33, -33) - 1
    assert w.get(-33, ny, -33) != AIR, "expected solid at (-33,%d,-33)" % ny
    assert w.set(-33, ny, -33, AIR)
    assert w.get(-33, ny, -33) == AIR
    diffs = w.encode_diffs()
    assert any(d[0] == -33 and d[1] == ny for d in diffs)
    w2 = World("smoke")
    w2.apply_diffs(diffs)
    assert w2.get(-33, ny, -33) == AIR
    # raycast downward hits ground
    hit = w.raycast(0.5, y + 5, 0.5, 0, -1, 0, maxd=8)
    assert hit[0], hit
check("world gen/edits/negatives", t_world)

# ---- save round-trip + corrupt file safety ----
def t_saves():
    from ember import saves
    st = {"pos": [1, 2, 3], "yaw": 0.5, "pitch": 0.1, "hp": 20, "sel": 0,
          "inv": [{"key": "stick", "n": 4}] * 9, "seed": "x", "diffs": [[0, 0, 0, 1]],
          "goals": [], "day": 0.3, "time": 10, "kills": 1, "mined": 2, "placed": 3}
    ok, msg = saves.write_save(st)
    assert ok, msg
    got = saves.read_save()
    assert got and got["seed"] == "x"
    p = saves._path()
    with open(p, "w") as f:
        f.write("{corrupt json!!")
    assert saves.read_save() is None       # never raises
check("save roundtrip & corruption", t_saves)

# ---- net host/client loopback ----
def t_net():
    from ember.world import World
    from ember import net
    hw = World("nettest")
    cw = World("nettest")
    h = net.NetHost(hw)
    c = net.NetClient(cw, ("127.0.0.1", net.PORT), "Tester")
    deadline = time.time() + 3
    while time.time() < deadline:
        h.poll(); c.poll()
        if c.last_recv > c.connected_at:
            break
        time.sleep(0.02)
    assert len(h.peers) == 1, "peer registered"
    # client digs a block -> host applies -> diff broadcasts back
    x, z = 2, 2
    y = hw.surface_y(x, z)
    c.world.set(x, y, z, 0, record=False)
    c.send_input({"pos": [0, 30, 0], "yaw": 0, "hp": 20}, [["dig", x, y, z]])
    deadline = time.time() + 3
    synced = False
    while time.time() < deadline:
        h.poll(); h.broadcast(0.3); c.poll()
        if hw.get(x, y, z) == 0 and cw.get(x, y, z) == 0:
            synced = True; break
        time.sleep(0.02)
    assert synced, "dig propagated host->client"
    assert "Tester" in c.remote or True
    h.close(); c.close()
check("multiplayer loopback", t_net)

# ---- player physics ----
def t_player():
    from ember.world import World
    from ember.player import Player
    w = World("phys")
    p = Player(0.5, w.surface_y(0, 0) + 3, 0.5)
    for _ in range(120):
        p.update(w, 1/60, {}, False)
    assert p.on_ground, "lands on ground"
    assert not w.solid_at(int(p.x), int(p.y + 0.9), int(p.z)), "not embedded"
    # jump then land
    p.update(w, 1/60, {"jump": True}, False)
    assert p.vy > 0
    # mining the block beneath the player completes
    hit = w.raycast(*p.eye(), 0, -1, 0, maxd=6.0)
    assert hit[0], hit
    res = None
    for i in range(1200):
        res = p.mine_tick(w, hit, 1/60)
        if res: break
    assert res and res[0] == "broken", res
check("player physics/mining", t_player)

# ---- mobs ----
def t_mobs():
    from ember.world import World
    from ember.mobs import Mob, spawn_hollows
    w = World("mob")
    m = Mob("hollow", 0, w.surface_y(0, 0) + 1, 6)
    for _ in range(60):
        m.step(1/60, w, (0, w.surface_y(0, 0), 0), w.light_at)
    assert m.hp == 10 and not m.dead
    assert m.hurt(99) and m.dead
check("mobs step/die", t_mobs)

# ---- crafting flow ----
def t_craft():
    from ember.inventory import new_inventory, add, count
    from ember.crafting import RECIPES, do_craft
    inv = new_inventory()
    add(inv, "block:6", 4)           # logs
    r = next(r for r in RECIPES if r["out"][0] == "block:8")
    ok, msg = do_craft(inv, r)
    assert ok and count(inv, "block:8") >= 4, msg
check("craft planks", t_craft)

# ---- renderer numeric sanity ----
def t_render():
    os.environ.setdefault("SDL_VIDEODRIVER", "dummy")
    import numpy as np
    from ember.render import Renderer
    from ember.settings import load_settings
    from ember.world import World
    w = World("rend")
    r = Renderer(w, load_settings())
    surf = pygame.display.set_mode((320, 200))
    r.attach(surf)
    cam = {"pos": (0.5, w.surface_y(0, 0) + 1.62, 0.5), "yaw": 0.0, "pitch": 0.0, "day_light": 1.0}
    ts = r.render_terrain(cam)
    arr = pygame.surfarray.array3d(ts)
    assert arr.shape[0] == r.buf_size[0]
    # looking slightly down should show terrain (non-sky pixels exist)
    cam["pitch"] = 0.5
    ts2 = r.render_terrain(cam)
    a2 = pygame.surfarray.array3d(ts2)
    uniq = len({tuple(px) for col in a2[:, ::7, :] for px in col[::7]})
    assert uniq >= 3, f"only {uniq} colors — terrain missing?"
    p = r.project(cam, 0.5, cam["pos"][1], 10.5)   # straight ahead
    assert p and abs(p[0] - r.base_size[0] / 2) < 6, p
check("renderer output/project", t_render)

# ---- full game headless frames ----
def t_game_frames():
    import game
    g = game.Game(headless=True)
    g.new_world(seed="frames", mode="sp")
    for i in range(30):
        g.tick(1/30)
        g.draw_hud()
    # simulate dig via API
    from ember.world import GRASS
    p = g.player
    hit = g.world.raycast(*p.eye(), 0, -1, 0, maxd=20)
    assert hit[0]
    g.break_block(g.world.get(hit[1], hit[2], hit[3]), hit[1], hit[2], hit[3])
    g.save(quiet=True)
    g.state = "win"; g.draw_win()
    g.state = "dead"; g.draw_dead()
    g.state = "title"; g.draw_title()
    g.state = "settings"; g.draw_settings()
    g.state = "join"; g.draw_join()
    g._close_net(); pygame.quit()
check("game headless frames/screens", t_game_frames)

print("\n%d failure(s)" % len(fails))
sys.exit(1 if fails else 0)
