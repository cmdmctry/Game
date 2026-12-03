"""EMBERFALL — native Python/pygame entry point.

Run:  python game.py            (from this folder)
States: title -> play <-> inventory/craft overlay, death, win, settings, join.
Single-player and LAN multiplayer (authoritative host, see ember/net.py).

Bug fixes vs the old HTML build:
- HUD no longer crashes after an objective completes (goal index clamped).
- Every item/block id validated at import; unknown ids can't appear in saves.
- Autosave on a timer + on quit; corrupt saves never block boot.
- Pointer-lock loss (alt-tab) pauses instead of eating input.
"""
from __future__ import annotations

import math
import os
import random
import sys
import time

# Frozen-exe fix: make sure this file's directory (which contains the ember/
# package) is importable. PyInstaller onefile/onedir builds normally handle
# this, but site-init-disabled or exotic bootloader configs can drop cwd from
# sys.path, producing "ModuleNotFoundError: No module named 'ember'".
_HERE = os.path.dirname(os.path.abspath(
    getattr(sys, "_MEIPASS", os.path.abspath(__file__))))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

os.environ.setdefault("PYGAME_HIDE_SUPPORT_PROMPT", "1")
import pygame  # noqa: E402

from ember import audio, net  # noqa: E402
from ember.blocks import BLOCKS, ITEMS, block, item, display_name  # noqa: E402
from ember.crafting import QUESTS, RECIPES, SMELT, EMBER_BLADE_RECIPE  # noqa: E402
from ember import crafting, inventory as inv_mod  # noqa: E402
from ember.inventory import HOTBAR, add, count, remove  # noqa: E402
from ember.mobs import Mob, spawn_hollows  # noqa: E402
from ember.player import Player, PW, PH  # noqa: E402
from ember.render import Renderer  # noqa: E402
from ember.saves import has_save, read_save, write_save, delete_save  # noqa: E402
from ember.settings import load_settings, set_setting  # noqa: E402
from ember.world import (World, GRASS, DIRT, STONE, LOG, LEAVES, SNOW, WATER,  # noqa: E402
                         CRAFTING, FURNACE, TORCH, EMBER_SHARD, LAVA)

DAY_LEN = 180.0          # seconds per full day/night cycle
TITLE = "EMBERFALL"


def day_light_of(t):
    """t in [0,1) fraction of day -> light 0..1."""
    return max(0.06, min(1.0, math.sin(t * math.tau) * 1.4 + 0.5))


class Game:
    def __init__(self, headless=False):
        pygame.init()
        self.headless = headless or "--headless" in sys.argv
        flags = pygame.DOUBLEBUF | pygame.HWSURFACE if not self.headless else 0
        if self.headless:
            os.environ["SDL_VIDEODRIVER"] = "dummy"
        self.screen = pygame.display.set_mode((960, 540), flags)
        pygame.display.set_caption(TITLE)
        self.clock = pygame.time.Clock()
        self.renderer = Renderer(None, load_settings())
        self.renderer.attach(self.screen)
        self.state = "title"
        self.settings = load_settings()
        self.player = None
        self.world = None
        self.mode = "sp"                 # sp | host | client
        self.nethost = None
        self.netcli = None
        self.mobs: list[Mob] = []
        self.goals = {}                  # stat -> progress
        self.quest_i = 0
        self.day_t = 0.25                # start mid-morning
        self.elapsed = 0.0
        self.msgs: list[tuple[float, str]] = []
        self.ui_open = None              # None | 'inv' | 'craft' | 'settings'
        self.locked = False
        self.fps = 0.0
        self._fps_acc = 0.0
        self._fps_n = 0
        self._last_autosave = 0.0
        self._net_accum = 0.0
        self._input_accum = 0.0
        self.pending_actions: list[list] = []
        self.stats = {"kills": 0, "mined": 0, "placed": 0}
        self.join_ip = ""
        self.font_cache: dict[tuple, pygame.Surface] = {}

    # ------------------------------------------------------------- util --
    def say(self, text, dur=3.5):
        self.msgs.append((time.time() + dur, text))
        if len(self.msgs) > 5:
            self.msgs.pop(0)

    def txt(self, s, size=18, col=(235, 235, 240)):
        key = (s, size, col)
        surf = self.font_cache.get(key)
        if surf is None:
            f = pygame.font.SysFont("consolas,menlo,monospace", size)
            surf = f.render(s, True, col)
            if len(self.font_cache) < 512:      # bounded cache
                self.font_cache[key] = surf
        return surf

    # -------------------------------------------------------- new world --
    def new_world(self, seed=None, mode="sp"):
        seed = seed if seed else (self.settings.get("seed") or random.randint(1, 10 ** 8))
        self.world = World(seed)
        self.player = Player()
        sx, sz = 0, 0
        sy = self.world.surface_y(sx, sz) + 2
        self.player.x, self.player.y, self.player.z = float(sx), float(sy), float(sz)
        self.player.spawn = (self.player.x, self.player.y, self.player.z)
        self.renderer.world = self.world
        self.renderer._slab_key = None
        self._rev_seen = self.world.rev
        self.mobs = []
        self.goals = {}
        self.quest_i = 0
        self.day_t = 0.25
        self.stats = {"kills": 0, "mined": 0, "placed": 0}
        self.mode = mode
        self._close_net()
        try:
            if mode == "host":
                self.nethost = net.NetHost(self.world, self.settings.get("name", "Host"))
                self.nethost.on_dig = self._peer_dig
                self.nethost.on_place = self._peer_place
                self.say("Hosting on port %d — friends can join your LAN IP." % net.PORT)
            elif mode == "client":
                self.netcli = net.NetClient(self.world, self.join_ip or "127.0.0.1",
                                            self.settings.get("name", "Player"))
                self.say("Joining %s..." % self.join_ip)
        except OSError as e:
            self.say(f"Multiplayer unavailable: {e}")
            self.mode = "sp"
        self.state = "play"
        if not self.headless:
            audio.init()
            audio.start_music(self.settings)
            pygame.event.post(pygame.event.Event(pygame.USEREVENT, ev="lock"))

    def _invalidate_render(self):
        """Force the renderer to re-grab its terrain slab after any block edit."""
        if self.world is not None:
            self._rev_seen = self.world.rev
            self.renderer._slab_key = None

    def _close_net(self):
        if self.nethost:
            self.nethost.close(); self.nethost = None
        if self.netcli:
            self.netcli.close(); self.netcli = None

    # ------------------------------------------------------------ save ---
    def save(self, quiet=False):
        if not self.world or not self.player:
            return
        st = self.player.to_save()
        st.update({
            "diffs": self.world.encode_diffs(), "seed": self.world.seed_text,
            "goals": [{"i": k, "v": v} for k, v in self.goals.items()],
            "quest": self.quest_i, "day": self.day_t, "time": self.elapsed,
            "kills": self.stats["kills"], "mined": self.stats["mined"],
            "placed": self.stats["placed"],
        })
        ok, msg = write_save(st)
        if not quiet:
            self.say(msg)

    def load(self):
        st = read_save()
        if not st:
            self.say("No valid save found.")
            return False
        self.new_world(seed=st["seed"], mode="sp")
        self.world.apply_diffs(st["diffs"])
        self._invalidate_render()
        self.player.from_save(st)
        self.quest_i = st.get("quest", 0)
        self.goals = {g["i"]: g["v"] for g in st.get("goals", []) if isinstance(g, dict)}
        self.day_t = st.get("day", 0.25) % 1.0
        self.elapsed = st.get("time", 0.0)
        self.stats = {"kills": st.get("kills", 0), "mined": st.get("mined", 0),
                      "placed": st.get("placed", 0)}
        if self.player.max_hp > 20:
            pass
        self.state = "play"
        self.say("World loaded.")
        return True

    # ---------------------------------------------------- quest engine ---
    def bump(self, stat, n=1):
        self.goals[stat] = self.goals.get(stat, 0) + n
        q = QUESTS[self.quest_i] if self.quest_i < len(QUESTS) else None
        if q and q["stat"] == stat and self.goals[stat] >= q["need"]:
            self.complete_quest(q)

    def complete_quest(self, q):
        for k, n in q["reward"]:
            inv_mod.add(self.player.inv, k, n)
        if q["id"] == "embers":
            self.player.max_hp += 4      # Heart Gem bonus
            self.player.heal(99)
        audio.quest(self.settings)
        self.quest_i += 1
        nxt = QUESTS[self.quest_i] if self.quest_i < len(QUESTS) else None
        self.say(f"Quest complete: {q['title']}!" + (f" Next: {nxt['title']}" if nxt else ""))
        if q["id"] == "king":
            self.state = "win"

    def current_quest(self):
        return QUESTS[self.quest_i] if self.quest_i < len(QUESTS) else None

    # ------------------------------------------------- block interactions --
    def break_block(self, bid, x, y, z):
        b = BLOCKS[bid]
        drop = b["drop"]
        amt = b["amount"]
        self.world.set(x, y, z, 0)
        self.stats["mined"] += 1
        self.bump("mine_block:%d" % bid)
        if b["drop"] == "item:ember":
            self.bump("mine_item:ember")
        if drop:
            n = 1 if amt >= 1 else (1 if random.random() < amt else 0)
            if n:
                left = inv_mod.add(self.player.inv, drop, n)
                if left == 0:
                    audio.pickup(self.settings)
        if b["tool"] == "axe" and bid == LOG:
            self.bump("logs")
        audio.dig("stone" if b["tool"] == "pickaxe" else "wood", self.settings)
        if self.nethost:
            self.nethost.queue_local_diffs()

    def place_block(self, bid, x, y, z):
        if self.world.set(x, y, z, bid):
            self.stats["placed"] += 1
            self.bump("place_block:%d" % bid)
            audio.place(self.settings)
            if self.nethost:
                self.nethost.queue_local_diffs()
            return True
        return False

    def _peer_dig(self, peer, x, y, z, bid):
        self.say(f"{peer.name} mined something.", 2.0)

    def _peer_place(self, peer, x, y, z, bid):
        pass

    # ------------------------------------------------------- crafting UI --
    def near_station(self):
        p = self.player
        table = furnace = False
        for dx in range(-2, 3):
            for dz in range(-2, 3):
                for dy in (-1, 0, 1):
                    b = self.world.get(int(p.x) + dx, int(p.y) + dy, int(p.z) + dz)
                    if b == CRAFTING:
                        table = True
                    elif b == FURNACE:
                        furnace = True
        return table, furnace

    def do_recipe(self, r):
        table, furnace = self.near_station()
        if r.get("station") == "table" and not table:
            self.say("Stand near a crafting table.")
            return
        ok, msg = crafting.do_craft(self.player.inv, r)
        self.say(msg)
        if ok:
            out_key = r["out"][0]
            self.bump("craft_" + out_key.replace("block:", "block").replace(":", "_"))
            if out_key == "stone_pickaxe":
                self.bump("craft_stone_pickaxe")
            if out_key == "ember_blade":
                self.bump("craft_ember_blade")
            audio.craft(self.settings)

    def smelt_once(self):
        for src, (dst, n) in SMELT.items():
            if count(self.player.inv, "coal") >= 1 and count(self.player.inv, src) >= 1:
                remove(self.player.inv, src, 1)
                remove(self.player.inv, "coal", 1)
                inv_mod.add(self.player.inv, dst, n)
                if dst == "iron":
                    self.bump("smelt_iron")
                audio.smelt(self.settings)
                self.say(f"Smelted 1 {src} -> {n}x {dst}.")
                return
        self.say("Nothing to smelt (need ore + coal).")

    # ------------------------------------------------------------- mobs --
    def update_mobs(self, dt):
        dl = day_light_of(self.day_t)
        p = self.player
        # spawn at night
        if dl < 0.35 and random.random() < dt * 0.25 and len(self.mobs) < 8:
            self.mobs.extend(spawn_hollows(self.world, (p.x, p.y, p.z), 1, dl, self.mobs))
        # king spawns when blade crafted & night
        blade = any(s and s["key"] == "ember_blade" for s in p.inv)
        q = self.current_quest()
        if blade and q and q["id"] == "king" and dl < 0.3 \
                and not any(m.kind == "hollow_king" for m in self.mobs):
            a = random.uniform(0, math.tau)
            x, z = p.x + math.cos(a) * 14, p.z + math.sin(a) * 14
            y = self.world.surface_y(int(x), int(z)) + 1
            self.mobs.append(Mob("hollow_king", x, y, z))
            self.say("The Hollow King rises!")
        light_at = self.world.light_at
        for m in list(self.mobs):
            m.step(dt, self.world, (p.x, p.y, p.z), light_at)
            d = math.dist((m.x, m.y, m.z), (p.x, p.y, p.z))
            if m.dead:
                if m.death_t > 1.2:
                    self.mobs.remove(m)
                continue
            # daylight burn for hollows
            if dl > 0.75 and m.kind == "hollow":
                m.burn += dt
                if m.burn > 2.0:
                    m.dead = True
                    continue
            if d < 1.1 and m.attack_cd <= 0:
                dmg = 2 if m.kind == "hollow" else 5
                p.hurt(dmg)
                m.attack_cd = 1.0
                audio.hurt(self.settings)
        self.mobs = [m for m in self.mobs if not m.dead or m.death_t < 1.2]

    def attack_mob(self):
        p = self.player
        fx, fy, fz = p.forward()
        ex, ey, ez = p.eye()
        held = p.held_item()
        dmg = (held or {}).get("dmg", 1)
        best, bestd = None, 3.6
        for m in self.mobs:
            if m.dead:
                continue
            mx, my, mz = m.x - ex, m.y + 0.7 - ey, m.z - ez
            dist = math.sqrt(mx * mx + my * my + mz * mz)
            if dist > 3.6:
                continue
            dot = (mx * fx + my * fy + mz * fz) / (dist or 1)
            if dot > 0.75 and dist < bestd:
                best, bestd = m, dist
        if best:
            killed = best.hurt(dmg)
            if killed:
                self.stats["kills"] += 1
                self.bump("kill_hollow")
                if best.kind == "hollow_king":
                    self.bump("kill_hollow_king")
                audio.craft(self.settings)
                self.say(f"Slew the {best.kind.replace('_', ' ')}!")
            else:
                audio.click(self.settings)

    # --------------------------------------------------------- shooting --
    def shoot_action(self, button):
        p = self.player
        hit = self.world.raycast(*p.eye(), *p.forward(), maxd=6.0)
        if button == 1:   # left: mine / attack
            if not self._attack_if_mob():
                self._mine_at(hit)
        elif button == 3:  # right: place / use / eat
            held = p.held_stack()
            if held and held["key"].startswith("block:"):
                ok, hx, hy, hz, nx, ny, nz = hit
                if ok:
                    if self.mode == "client":
                        px, py, pz = hx + nx, hy + ny, hz + nz
                        if self.world.get(px, py, pz) == 0:
                            self.pending_actions.append(["place", px, py, pz, int(held["key"][6:])])
                            self.world.set(px, py, pz, int(held["key"][6:]))
                            held["n"] -= 1
                            if held["n"] <= 0:
                                p.inv[HOTBAR + p.sel] = None
                            self.bump("place_block:%d" % int(held["key"][6:]))
                            self.bump("placed")
                            audio.place(self.settings)
                    else:
                        if p.try_place(self.world, hit, held["key"]):
                            bid = int(held["key"][6:])
                            if bid == TORCH:
                                ok, hx, hy, hz, *_ = hit
                                self.world.relight_near(hx + nx, hy + ny, hz + nz)
                            self.bump("placed")
                            held["n"] -= 1
                            if held["n"] <= 0:
                                p.inv[HOTBAR + p.sel] = None
                            if bid in (CRAFTING, FURNACE):
                                self.ui_open = "craft"
                    return
                self.place_fail(hit)
            else:
                ok = hit[0]
                bid = self.world.get(*hit[1:4]) if ok else 0
                if bid == CRAFTING or bid == FURNACE:
                    self.ui_open = "craft"
                elif held:
                    healed = p.eat()
                    if healed:
                        self.say(f"Ate it. +{healed} hearts.")
                        audio.pickup(self.settings)

    def place_fail(self, hit):
        pass

    def _attack_if_mob(self):
        p = self.player
        fx, fy, fz = p.forward()
        ex, ey, ez = p.eye()
        for m in self.mobs:
            if m.dead:
                continue
            mx, my, mz = m.x - ex, m.y + 0.7 - ey, m.z - ez
            dist = math.sqrt(mx * mx + my * my + mz * mz)
            if dist < 3.6 and (mx * fx + my * fy + mz * fz) / (dist or 1) > 0.8:
                if self.mode == "client":
                    return False
                killed = m.hurt((p.held_item() or {}).get("dmg", 1))
                if killed:
                    self.stats["kills"] += 1
                    if m.kind == "hollow_king":
                        self.bump("kill_hollow_king")
                    self.say(f"Slew the {m.kind.replace('_', ' ')}!")
                return True
        return False

    # ----------------------------------------------------------- mining --
    def _mine_at(self, hit):
        """Complete-break handler shared by click & hold paths."""
        p = self.player
        res = p.mine_tick(self.world, hit, self.dt)
        if not res:
            return
        _, bid, x, y, z = res
        if self.mode == "client":
            self.pending_actions.append(["dig", x, y, z])
            self.world.set(x, y, z, 0)
            self.stats["mined"] += 1
            self.bump("mine_block:%d" % bid)
            drop = BLOCKS[bid].get("drop")
            if drop:
                inv_mod.add(p.inv, drop, 1)
                if drop == "item:ember":
                    self.bump("mine_item:ember")
            audio.dig("wood", self.settings)
        else:
            self.break_block(bid, x, y, z)

    def hold_mining(self, dt):
        p = self.player
        if pygame.mouse.get_pressed(3)[0] if not self.headless else False:
            hit = self.world.raycast(*p.eye(), *p.forward(), maxd=6.0)
            self._mine_at(hit)
        else:
            p.mining = None

    # ------------------------------------------------------------- tick --
    def tick(self, dt):
        self.dt = dt
        p, w = self.player, self.world
        if self.renderer._slab_key is not None and getattr(w, 'rev', 0) != self._rev_seen:
            self._invalidate_render()
        keys = pygame.key.get_pressed()
        km = {
            "fwd": keys[pygame.K_w] or keys[pygame.K_UP],
            "back": keys[pygame.K_s] or keys[pygame.K_DOWN],
            "left": keys[pygame.K_a] or keys[pygame.K_LEFT],
            "right": keys[pygame.K_d] or keys[pygame.K_RIGHT],
            "jump": keys[pygame.K_SPACE],
        }
        sprint = keys[pygame.K_LSHIFT] or keys[pygame.K_RSHIFT]
        was_air = not p.on_ground
        p.update(w, dt, km, sprint)
        if was_air and p.on_ground:
            pass  # landing (thud handled by footstep timer)
        # footsteps every ~2.4 blocks walked
        if p.step_dist > 2.4:
            p.step_dist = 0.0
            bid = w.get(int(p.x), int(p.y - 0.2), int(p.z))
            audio.step("splash" if bid == WATER else "grass", self.settings)
        # day cycle (host/sp only; clients sync from state)
        if self.mode != "client":
            self.day_t = (self.day_t + dt / DAY_LEN) % 1.0
        # mobs host-side only
        if self.mode != "client":
            self.update_mobs(dt)
        # continuous mining while LMB held
        self.hold_mining(dt)
        # net ticks
        self._net_accum += dt
        if self.nethost and self._net_accum >= 1.0 / net.TICK_HZ:
            self._net_accum = 0.0
            self.nethost.local_state["pos"] = [p.x, p.y, p.z]
            self.nethost.local_state["yaw"] = p.yaw
            self.nethost.host_hp = p.hp
            self.nethost.queue_local_diffs()
            self.nethost.poll()
            self.nethost.broadcast(self.day_t)
        if self.netcli:
            self._input_accum += dt
            if self._input_accum >= 1.0 / net.INPUT_HZ:
                self._input_accum = 0.0
                state = {"pos": [round(p.x, 2), round(p.y, 2), round(p.z, 2)],
                         "yaw": round(p.yaw, 2), "hp": p.hp}
                acts = self.pending_actions[:8]
                self.pending_actions = self.pending_actions[8:]
                self.netcli.send_input(state, acts)
            self.netcli.poll()
            if self.netcli.day_time is not None:
                self.day_t = self.netcli.day_time
            if not self.netcli.alive and time.time() - self.netcli.connected_at > 8:
                self.say("Lost connection to host.", 6)
                self._close_net(); self.mode = "sp"
        # autosave
        am = self.settings.get("autosave_minutes", 2)
        if am and self.mode == "sp" and time.time() - self._last_autosave > am * 60:
            self._last_autosave = time.time()
            self.save(quiet=True)
        if not p.alive and self.state == "play":
            self.state = "dead"
            audio.death(self.settings)

    # ------------------------------------------------------------ draw ---
    def draw_hud(self):
        scr, p = self.screen, self.player
        if getattr(self.world, 'rev', 0) != self._rev_seen:
            self._invalidate_render()
        W, H = scr.get_size()
        cam = p.cam(day_light_of(self.day_t), self.settings.get("bobbing", True))
        self.renderer.draw_world(cam)
        hit = self.world.raycast(*p.eye(), *p.forward(), maxd=6.0)
        self.renderer.draw_selection(cam, hit)
        # remote players
        if self.netcli:
            for name, st in self.netcli.remote.items():
                pos = st[0]
                self.renderer.draw_entity_sprite(cam, pos[0], pos[1], pos[2],
                                                (80, 160, 255), 0.7, (240, 240, 240), name)
            hp = self.netcli.host_pos
            self.renderer.draw_entity_sprite(cam, hp[0], hp[1], hp[2],
                                             (255, 210, 90), 0.7, (240, 240, 240), "HOST")
        # mobs
        for m in self.mobs:
            if m.dead:
                continue
            col = (120, 40, 160) if m.kind == "hollow_king" else (40, 40, 50)
            self.renderer.draw_entity_sprite(cam, m.x, m.y, m.z, col, 0.8,
                                             (200, 60, 60) if m.kind == "hollow_king" else (90, 200, 90),
                                             m.kind.replace("_", " ").title() if m.kind == "hollow_king" else None)
        # crosshair
        cx, cy = W // 2, H // 2
        pygame.draw.line(scr, (240, 240, 240), (cx - 8, cy), (cx - 3, cy), 2)
        pygame.draw.line(scr, (240, 240, 240), (cx + 3, cy), (cx + 8, cy), 2)
        pygame.draw.line(scr, (240, 240, 240), (cx, cy - 8), (cx, cy - 3), 2)
        pygame.draw.line(scr, (240, 240, 240), (cx, cy + 3), (cx, cy + 8), 2)
        # mining crack bar
        if p.mining:
            bid = self.world.get(*p.mining[:3])
            need = p.dig_time(bid) or 1
            frac = min(1.0, p.mining[3] / need)
            pygame.draw.rect(scr, (20, 20, 20), (cx - 30, cy + 16, 60, 8))
            pygame.draw.rect(scr, (255, 180, 60), (cx - 29, cy + 17, int(58 * frac), 6))
        # hearts + hunger
        hearts = int(math.ceil(p.max_hp / 2))
        for i in range(min(hearts, 10)):
            x = 14 + i * 22
            filled = max(0.0, min(1.0, (p.hp - i * 2) / 2))
            pygame.draw.circle(scr, (60, 20, 24), (x + 8, H - 88), 9)
            if filled > 0:
                c = pygame.Surface((18, 18), pygame.SRCALPHA)
                pygame.draw.circle(c, (220, 60, 60), (9, 9), int(9 * filled) + 2)
                scr.blit(c, (x, H - 97))
        for i in range(10):
            x = 14 + i * 18
            hg = max(0.0, min(1.0, (p.hunger - i * 2) / 2))
            pygame.draw.circle(scr, (90, 60, 20) if hg > 0 else (40, 40, 40), (x + 7, H - 66), 7)
        # hotbar
        slot = 44
        bx = W // 2 - slot * 4.5
        for i in range(9):
            r = pygame.Rect(bx + i * slot, H - 52, slot - 4, slot - 4)
            pygame.draw.rect(scr, (255, 255, 255) if i == p.sel else (90, 90, 100), r, 2)
            pygame.draw.rect(scr, (10, 10, 14), r.inflate(-4, -4))
            stack = p.inv[HOTBAR + i]
            if stack:
                scr.blit(self.renderer.stack_icon(stack), r.move(6, 6).inflate(-12, -12))
                t = self.txt(str(stack["n"]), 14)
                scr.blit(t, (r.right - t.get_width() - 2, r.bottom - t.get_height()))
        # quest tracker (clamped — old build crashed past last objective)
        q = self.current_quest()
        if q:
            prog = self.goals.get(q["stat"], 0)
            label = f"{q['title']}: {q['desc']}  [{min(prog, q['need'])}/{q['need']}]"
            t = self.txt(label[:70], 16, (255, 210, 120))
            pygame.draw.rect(scr, (0, 0, 0), t.get_rect().inflate(10, 6).move(6, 6))
            scr.blit(t, (11, 9))
        # messages
        now = time.time()
        self.msgs = [(e, m) for e, m in self.msgs if e > now]
        for i, (_, m) in enumerate(self.msgs[-4:]):
            t = self.txt(m, 16)
            pygame.draw.rect(scr, (0, 0, 0), t.get_rect().inflate(8, 4).move(6, H - 170 - i * 24))
            scr.blit(t, (10, H - 168 - i * 24))
        # hurt vignette
        if p.hurt_t > 0:
            v = pygame.Surface((W, H), pygame.SRCALPHA)
            v.fill((180, 0, 0, int(90 * p.hurt_t)))
            scr.blit(v, (0, 0))
        if self.settings.get("show_fps"):
            scr.blit(self.txt(f"{self.fps:.0} fps", 14, (180, 255, 180)), (W - 80, 8))
        tag = {"sp": "", "host": f" HOST ({len(self.nethost.peers) if self.nethost else 0})",
               "client": " CLIENT"}[self.mode]
        scr.blit(self.txt(tag.strip(), 14, (140, 200, 255)), (W - 150, 26))

    def draw_overlay_panel(self, title, lines, hint):
        scr = self.screen
        W, H = scr.get_size()
        ov = pygame.Surface((W, H), pygame.SRCALPHA)
        ov.fill((5, 6, 12, 210))
        scr.blit(ov, (0, 0))
        t = self.txt(title, 28, (255, 180, 80))
        scr.blit(t, (W // 2 - t.get_width() // 2, 24))
        y = 70
        for ln in lines:
            tt = self.txt(ln, 16)
            scr.blit(tt, (40, y))
            y += 22
        tt = self.txt(hint, 16, (255, 220, 150))
        scr.blit(tt, (40, H - 36))

    def draw_inventory(self):
        p = self.player
        lines = []
        for i, s in enumerate(p.inv):
            if s:
                nm = display_name(s)
                lines.append(f"slot {i}: {nm} x{s['n']}   [{'E%d' % i if i < 9 else str(i)}]")
        if not lines:
            lines = ["(empty pack)"]
        table, furnace = self.near_station()
        recs = crafting.recipes_for(p.inv, table, True)
        craft_lines = []
        for idx, r in enumerate(recs[:14]):
            ok = crafting.can_craft(p.inv, r)
            outk = r["out"][0]
            craft_lines.append(f"[{idx}] {'x' if ok else '-'} {r['out'][1]}x {self._iname(outk)}"
                               f"  <- {', '.join(f'{n}x {self._iname(k)}' for k, n in r['in'])}"
                               f"{'  (table)' if r.get('station') == 'table' else ''}")
        self.draw_overlay_panel(
            "PACK & CRAFTING" + ("  [near table]" if table else "") + ("  [near furnace]" if furnace else ""),
            lines[:10] + ["", "Recipes:"] + craft_lines,
            "Number keys craft  |  F smelt (needs furnace+coal+ore)  |  Q eat  |  Esc close")

    def _iname(self, key):
        try:
            if key.startswith("block:"):
                return BLOCKS[int(key[6:])]["name"]
            return ITEMS[key]["name"]
        except KeyError:
            return key

    def draw_title(self):
        scr = self.screen
        W, H = scr.get_size()
        scr.fill((8, 10, 20))
        big = self.txt(TITLE, 64, (255, 140, 50))
        scr.blit(big, (W // 2 - big.get_width() // 2, 80))
        sub = self.txt("a voxel survival tale — dig deep, forge the Ember Blade, end the Hollow King",
                       16, (170, 180, 210))
        scr.blit(sub, (W // 2 - sub.get_width() // 2, 160))
        opts = ["[N] New World        [L] Load Save" if has_save() else "[N] New World",
                "[H] Host LAN game    [J] Join LAN game",
                "[S] Settings         [I] Seed: " + (self.settings.get("seed") or "(random)"),
                "[any key] also starts a new world", "[ESC] Quit"]
        y = 240
        for o in opts:
            t = self.txt(o, 20)
            scr.blit(t, (W // 2 - t.get_width() // 2, y))
            y += 34
        ips = ", ".join(net.lan_ips())
        t = self.txt("LAN IPs: " + ips, 14, (120, 160, 220))
        scr.blit(t, (W // 2 - t.get_width() // 2, H - 40))

    def draw_dead(self):
        if self.world is not None:
            self.draw_hud()
        else:
            self.screen.fill((20, 6, 8))
        self.draw_overlay_panel("YOU DIED", ["The Hollows take you deeper...", ""],
                                "[R] Respawn (keeps quests)   [T] Back to title")

    def draw_win(self):
        self.draw_overlay_panel("EMBERFALL ENDS", [
            "The Hollow King crumbles to ash. The shards dim, and dawn finally breaks.",
            "", f"Time survived: {int(self.elapsed)}s   Blocks mined: {self.stats['mined']}"
            f"   Kills: {self.stats['kills']}", "", "Thanks for playing."],
            "[T] Title screen")

    def draw_settings(self):
        s = self.settings
        lines = [
            f"[1] render_scale ......... {s['render_scale']:.2f}   (-/= change)",
            f"[2] master_volume ........ {s['master_volume']:.0%}",
            f"[3] mouse_sensitivity .... {s['mouse_sensitivity']:.1f}",
            f"[4] fov .................. {s['fov']}",
            f"[5] show_fps ............. {s['show_fps']}",
            f"[6] bobbing .............. {s['bobbing']}",
            f"[7] autosave_minutes ..... {s['autosave_minutes']}",
            f"[8] name ................. {s['name']}",
        ]
        self.draw_overlay_panel("SETTINGS", lines, "[Esc] close (auto-saved)")

    def draw_join(self):
        self.draw_overlay_panel("JOIN LAN GAME", [
            "Type host IP then Enter.", "", f"Current: {self.join_ip or '(none)'}",
            "Try: " + ", ".join(net.lan_ips()), "", "Keys: digits, '.', backspace, Enter"],
            "[Esc] cancel")

    # ------------------------------------------------------------- events --
    def handle_events(self):
        for e in pygame.event.get():
            if e.type == pygame.QUIT:
                return "quit"
            if self.state == "title":
                if e.type == pygame.KEYDOWN:
                    k = e.key
                    if k == pygame.K_n:
                        self.new_world(mode="sp")
                    elif k == pygame.K_l and has_save():
                        self.load()
                    elif k == pygame.K_h:
                        self.new_world(mode="host")
                    elif k == pygame.K_j:
                        self.state = "join"; self.join_ip = ""
                    elif k == pygame.K_s:
                        self.state = "settings"
                    elif k == pygame.K_i:
                        set_setting("seed", str(random.randint(1, 999999)))
                        self.settings = load_settings()
                    elif k == pygame.K_ESCAPE:
                        return "quit"
            elif self.state == "join":
                if e.type == pygame.KEYDOWN:
                    if e.key == pygame.K_ESCAPE:
                        self.state = "title"
                    elif e.key == pygame.K_RETURN:
                        self.new_world(mode="client")
                    elif e.key == pygame.K_BACKSPACE:
                        self.join_ip = self.join_ip[:-1]
                    elif e.unicode and e.unicode.isalnum() or e.unicode == ".":
                        self.join_ip += e.unicode
            elif self.state == "settings":
                if e.type == pygame.KEYDOWN:
                    self.settings_event(e.key)
                    if e.key == pygame.K_ESCAPE:
                        self.state = "title"
            elif self.state == "dead":
                if e.type == pygame.KEYDOWN:
                    if e.key == pygame.K_r:
                        self.player.respawn(); self.state = "play"
                    elif e.key == pygame.K_t:
                        self.state = "title"; self._close_net(); self.mode = "sp"
            elif self.state == "win":
                if e.type == pygame.KEYDOWN and e.key == pygame.K_t:
                    self.state = "title"; self._close_net(); self.mode = "sp"
            elif self.state == "play":
                if e.type == pygame.KEYDOWN:
                    if self.ui_open:
                        handled = self.ui_key(e.key)
                        if handled:
                            continue
                    if e.key == pygame.K_ESCAPE:
                        if self.ui_open:
                            self.ui_open = None
                        else:
                            self.ui_open = "inv"
                        if not self.locked and not self.headless:
                            pass
                    elif e.key == pygame.K_e:
                        self.ui_open = "inv" if not self.ui_open else None
                    elif e.key == pygame.K_F and self.ui_open == "craft":
                        self.smelt_once()
                    elif e.key == pygame.K_q:
                        healed = self.player.eat()
                        if healed:
                            self.say(f"+{healed} hearts")
                    elif pygame.K_1 <= e.key <= pygame.K_9:
                        self.player.sel = e.key - pygame.K_1
                    elif e.key == pygame.K_p:
                        self.save()
                    elif e.key == pygame.K_F3:
                        set_setting("show_fps", not self.settings["show_fps"])
                elif e.type == pygame.MOUSEBUTTONDOWN:
                    if not self.locked and not self.headless:
                        pygame.mouse.set_grab(True)
                        self.locked = True
                    elif e.button in (1, 3):
                        if self.ui_open:
                            self.ui_click(e.button)
                        else:
                            self.shoot_action(e.button)
                    elif e.button == 4:
                        self.player.sel = (self.player.sel - 1) % 9
                    elif e.button == 5:
                        self.player.sel = (self.player.sel + 1) % 9
                elif e.type == pygame.MOUSEMOTION and self.locked and not self.ui_open:
                    sens = 0.0022 * self.settings.get("mouse_sensitivity", 1.0)
                    self.player.yaw += e.rel[0] * sens
                    self.player.pitch -= e.rel[1] * sens * (-1 if self.settings.get("invert_y") else 1)
                    self.player.pitch = max(-1.5, min(1.5, self.player.pitch))
                elif e.type == pygame.ACTIVEEVENT and hasattr(e, "gain") and not e.gain:
                    self.locked = False
                    pygame.mouse.set_grab(False)
        return None

    def ui_key(self, key):
        if self.ui_open in ("inv", "craft"):
            if pygame.K_1 <= key <= pygame.K_9:
                idx = key - pygame.K_1
                recs = crafting.recipes_for(self.player.inv, *self.near_station()[:2])
                if idx < len(recs):
                    self.do_recipe(recs[idx])
                return True
            if key == pygame.K_f:
                table, furnace = self.near_station()
                if furnace:
                    self.smelt_once()
                else:
                    self.say("Stand near a furnace to smelt.")
                return True
            if key in (pygame.K_e, pygame.K_ESCAPE):
                self.ui_open = None
                return True
        return False

    def ui_click(self, button):
        self.ui_open = None

    def settings_event(self, key):
        s = self.settings
        if key == pygame.K_1:
            set_setting("render_scale", max(0.5, s["render_scale"] - 0.25)); self.renderer.attach(self.screen)
        elif key == pygame.K_2:
            set_setting("master_volume", max(0.0, s["master_volume"] - 0.2))
        elif key == pygame.K_3:
            set_setting("mouse_sensitivity", max(0.2, s["mouse_sensitivity"] - 0.2))
        elif key == pygame.K_4:
            set_setting("fov", max(55, s["fov"] - 5))
        elif key == pygame.K_5:
            set_setting("show_fps", not s["show_fps"])
        elif key == pygame.K_6:
            set_setting("bobbing", not s["bobbing"])
        elif key == pygame.K_7:
            set_setting("autosave_minutes", (s["autosave_minutes"] + 1) % 11)
        elif key in (pygame.K_PLUS, pygame.K_EQUALS, pygame.K_KP_PLUS):
            set_setting("render_scale", min(2.0, s["render_scale"] + 0.25)); self.renderer.attach(self.screen)
        elif key == pygame.K_MINUS:
            set_setting("fov", min(100, s["fov"] + 5))
        # re-read cached settings
        self.settings = load_settings()

    # -------------------------------------------------------------- loop --
    def run(self, max_frames=None):
        frames = 0
        running = True
        while running:
            dt = min(0.05, self.clock.tick(60) / 1000.0)
            self._fps_acc += dt; self._fps_n += 1
            if self._fps_acc >= 0.5:
                self.fps = self._fps_n / self._fps_acc
                self._fps_acc = 0.0; self._fps_n = 0
            act = self.handle_events()
            if act == "quit":
                if self.state == "play":
                    self.save(quiet=True)
                running = False
                break
            if self.state == "play":
                self.elapsed += dt
                self.tick(dt)
                self.draw_hud()
                if self.ui_open in ("inv", "craft"):
                    self.draw_inventory()
            elif self.state == "title":
                self.draw_title()
            elif self.state == "dead":
                self.draw_dead()
            elif self.state == "win":
                self.draw_win()
            elif self.state == "settings":
                self.draw_settings()
            elif self.state == "join":
                self.draw_join()
            pygame.display.flip()
            frames += 1
            if max_frames and frames >= max_frames:
                break
        self._close_net()
        pygame.quit()


def main():
    g = Game()
    g.run()


if __name__ == "__main__":
    main()
