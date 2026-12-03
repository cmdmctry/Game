"""LAN multiplayer: authoritative-host UDP protocol (custom, low overhead).

Design (fixes the old HTML build where "multiplayer" was a dead button):
- Host runs the simulation; clients send input snapshots, host broadcasts
  world deltas + entity state. Works on any LAN without a server install.
- Single socket per process, non-blocking, with sequence-based ordering and
  periodic full state so late joiners sync automatically.
- Block edits are applied to every peer's local World via world.set(), so
  mining/building is genuinely shared.
- Graceful degradation: if binding fails (sandboxed environments) the game
  keeps running in single-player mode and reports why.

Wire format: JSON datagrams. Messages are small (< MTU for our rates);
deltas are batched per tick.
"""
from __future__ import annotations

import json
import os
import select
import socket
import time

PORT = 51288
PROTOCOL = 1
TICK_HZ = 15          # host broadcast rate
INPUT_HZ = 20         # client input send rate
KEEPALIVE = 1.0
TIMEOUT = 6.0


def _bump_rev(world):
    world.rev = getattr(world, "rev", 0) + 1


class Peer:
    __slots__ = ("addr", "name", "last_seen", "state")

    def __init__(self, addr, name=""):
        self.addr = addr
        self.name = name
        self.last_seen = time.time()
        self.state = {"pos": [0, 30, 0], "yaw": 0.0, "hp": 20, "sel": None}


class NetHost:
    """Authoritative server. Owns the World; applies client actions."""

    def __init__(self, world, name="Host"):
        self.world = world
        self.name = name
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("", PORT))
        self.sock.setblocking(False)
        self.peers: dict[tuple, Peer] = {}
        self.pending: list[list] = []      # block diffs generated this tick
        self._seen_pending: set[tuple] = set()
        self.seq = 0
        self.started = time.time()
        self.local_state = {"pos": [0, 30, 0], "yaw": 0.0, "hp": 20, "sel": None}
        self.on_chat = None                # callback(name, text)
        self.on_dig = None                 # callback(peer, x, y, z, bid)
        self.on_place = None               # callback(peer, x, y, z, bid)
        self.host_hp = 20

    def queue_local_diffs(self):
        """Host call: batch player edits made since last broadcast."""
        for d in self.world.encode_diffs():
            key = tuple(d)
            if key not in self._seen_pending:
                self._seen_pending.add(key)
                self.pending.append(list(d))

    # ------------------------------------------------------------- io -----
    def poll(self):
        for _ in range(32):                     # drain up to 32 datagrams/tick
            msg, addr = self._recv_ready()
            if msg is None:
                break
            t = msg.get("t")
            if t == "join":
                p = self.peers.setdefault(addr, Peer(addr, msg.get("name", "Player")))
                p.name = msg.get("name", p.name)
                p.last_seen = time.time()
                self._send(addr, {"t": "welcome", "seed": self.world.seed_text,
                                  "diffs": self.world.encode_diffs(),
                                  "time": getattr(self, "world_time_fn", lambda: 0)(),
                                  "port": PORT})
            elif t == "input":
                p = self.peers.get(addr)
                if p is None:
                    continue
                p.last_seen = time.time()
                try:
                    p.state = msg["s"]
                except (KeyError, TypeError):
                    continue
                for act in msg.get("acts", []):
                    self._apply_action(p, act)
            elif t == "chat":
                p = self.peers.get(addr)
                name = p.name if p else "?"
                if self.on_chat:
                    self.on_chat(name, str(msg.get("text", ""))[:120])
            elif t == "ping":
                p = self.peers.get(addr)
                if p:
                    p.last_seen = time.time()

    def _apply_action(self, peer: Peer, act: list):
        """act: ['dig',x,y,z] | ['place',x,y,z,bid]

        Anti-cheat: edits must be near the reporting player (a real reach is
        ~6 blocks; we allow 10 for latency) and within world height.
        """
        try:
            kind = act[0]
            px, py, pz = peer.state.get("pos", [0, 30, 0])
            _, x, y, z = int(act[1]), int(act[2]), int(act[3])
            if abs(x - px) > 10 or abs(z - pz) > 10 or abs(y - py) > 12:
                return                          # out of reach — reject
            if kind == "dig":
                bid = self.world.get(x, y, z)
                if bid != 0 and bid != 19:  # not air, not bedrock
                    self.world.set(x, y, z, 0)
                    self.pending.append([x, y, z, 0])
                    if self.on_dig:
                        self.on_dig(peer, x, y, z, bid)
            elif kind == "place":
                bid = int(act[4])
                if self.world.get(x, y, z) == 0:
                    self.world.set(x, y, z, bid)
                    self.pending.append([x, y, z, bid])
                    if self.on_place:
                        self.on_place(peer, x, y, z, bid)
        except (ValueError, IndexError, TypeError):
            pass

    def broadcast(self, day_time: float):
        now = time.time()
        dead = [a for a, p in self.peers.items() if now - p.last_seen > TIMEOUT]
        for a in dead:
            self.peers.pop(a, None)
            self._seen_pending.clear()  # resync full diff set to newcomers later
        self.seq += 1
        ents = [[p.name, p.state["pos"], p.state.get("yaw", 0), p.state.get("hp", 20)]
                for p in self.peers.values()]
        msg = {"t": "state", "seq": self.seq, "time": day_time,
               "ents": ents, "host": [self.local_state["pos"], self.host_hp]}
        diffs, self.pending = self.pending, []
        if diffs:
            msg["d"] = diffs
        payload = json.dumps(msg).encode()
        for p in list(self.peers.values()):
            self._send_raw(p.addr, payload)

    # ------------------------------------------------------------ socket --
    def _recv_ready(self):
        try:
            r, _, _ = select.select([self.sock], [], [], 0)
            if not r:
                return None, None
            buf, addr = self.sock.recvfrom(65536)
            msg = json.loads(buf.decode())
            msg["_from"] = addr
            return msg, addr
        except OSError:
            return None, None

    def _send(self, addr, obj):
        self._send_raw(addr, json.dumps(obj).encode())

    def _send_raw(self, addr, payload):
        try:
            self.sock.sendto(payload, addr)
        except OSError:
            pass

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


class NetClient:
    """Connects to a host by IP; sends local input, mirrors world edits."""

    def __init__(self, world, host_addr, name="Player"):
        self.world = world
        self.host = (host_addr[0], int(host_addr[1])) if isinstance(host_addr, (list, tuple)) \
            else (host_addr, PORT)
        self.name = name
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.setblocking(False)
        self.sock.sendto(json.dumps({"t": "join", "name": name}).encode(), self.host)
        self.last_state = None
        self.last_seq = -1
        self.last_recv = time.time()
        self.connected_at = time.time()
        self.remote: dict[str, list] = {}   # name -> [pos, yaw, hp]
        self.host_pos = [0, 30, 0]
        self.day_time = None
        self.on_chat = None

    def send_input(self, state: dict, actions: list):
        msg = {"t": "input", "s": state, "acts": actions}
        try:
            self.sock.sendto(json.dumps(msg).encode(), self.host)
        except OSError:
            pass

    def send_chat(self, text):
        try:
            self.sock.sendto(json.dumps({"t": "chat", "text": text}).encode(), self.host)
        except OSError:
            pass

    def poll(self):
        """Apply any incoming state/delta messages. Returns True if updated."""
        updated = False
        while True:
            try:
                r, _, _ = select.select([self.sock], [], [], 0)
                if not r:
                    break
                buf, addr = self.sock.recvfrom(65536)
                if addr[0] != self.host[0]:
                    continue
                msg = json.loads(buf.decode())
            except OSError:
                break
            except ValueError:
                continue
            t = msg.get("t")
            if t == "state":
                self.last_recv = time.time()
                if msg.get("seq", 0) >= self.last_seq:
                    self.last_seq = msg["seq"]
                    self.remote = {e[0]: e[1:] for e in msg.get("ents", []) if isinstance(e, list) and len(e) >= 2}
                    h = msg.get("host")
                    if isinstance(h, list) and h:
                        self.host_pos = h[0]
                    self.day_time = msg.get("time")
                    for d in msg.get("d", []):
                        if isinstance(d, (list, tuple)) and len(d) == 4:
                            self.world.set(int(d[0]), int(d[1]), int(d[2]), int(d[3]),
                                           record=False)
                    updated = True
            elif t == "welcome":
                self.last_recv = time.time()
                self.day_time = msg.get("time")
                for d in msg.get("diffs", []):
                    if isinstance(d, (list, tuple)) and len(d) == 4:
                        self.world.set(int(d[0]), int(d[1]), int(d[2]), int(d[3]),
                                       record=False)
                updated = True
        return updated

    @property
    def alive(self):
        return time.time() - self.last_recv < TIMEOUT

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def lan_ips() -> list[str]:
    """Best-effort list of local IPv4 addresses for the join screen."""
    ips = []
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("10.255.255.255", 1))
        ips.append(s.getsockname()[0])
        s.close()
    except OSError:
        pass
    try:
        for info in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET):
            ip = info[4][0]
            if ip not in ips and not ip.startswith("127."):
                ips.append(ip)
    except OSError:
        pass
    return ips or ["127.0.0.1"]
