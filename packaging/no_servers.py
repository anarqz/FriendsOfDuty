#!/usr/bin/env python3
"""No game server's address is in what is released, nor in the sources: where the servers are, Beholder's list says.

    python3 packaging/no_servers.py <file or folder>...   (zips are looked into)
    python3 packaging/no_servers.py --sources             every file of the repository
    python3 packaging/no_servers.py --test
"""
import io
import ipaddress
import json
import pathlib
import re
import subprocess
import sys
import zipfile

# Infinity's accounts, and its lists of rooms and servers.
SERVICES = (b"id", b"beholder")
# The game servers there are: refused wherever they stand, whatever else is allowed.
GAMES = (b"mkwmp", b"deluxekartmp", b"mk8-online", b"spyagentmp", b"starfoxmp", b"mtfrecompmp", b"diablo3mp", b"forzamp",
         b"opensmashmp", b"overbright", b"friendsofduty", b"bountyhuntermp")
# The last 16 bytes of the accounts' address. A compiler compares a text 16 bytes at a time and keeps them as a constant
# of its own, at a multiple of 16 in the program, with any other text right before it, which then looks like a part of the
# name. So a name that ends in "d" may pass by chance, one time in 16: none of GAMES does.
TAIL = b"d.infinitymp" + b".dev"
# The library asks the system which way out it has, and sends nothing there.
NOT_SERVERS = (b"1.1.1.1",)
A_GAME = re.compile(rb"(?i)(?:" + b"|".join(GAMES) + rb")\.(?:infinitymp|anarqz)\.dev")
INTO_A_NAME = re.compile(rb"(?i)://[a-z0-9._:@-]*\Z")
A_HOST = re.compile(rb"(?i)([a-z0-9-]+)\.(?:infinitymp|anarqz)\.dev")
AN_ADDRESS = re.compile(rb"(?i)(https?://)?(?<![\d.])(\d{1,3}(?:\.\d{1,3}){3})(?![\d.])(:\d{2,5}\b)?")


def public(ip):
    try:
        return ipaddress.ip_address(ip.decode()).is_global
    except ValueError:
        return False


def is_program(data):
    """A program or a library, by what is in it: Linux's have no ending."""
    if data[:4] == b"\x7fELF":
        return True
    at = int.from_bytes(data[60:64], "little")
    return data[:2] == b"MZ" and data[at:at + 4] == b"PE\0\0"


def only_the_tail(data, end):
    """The name that ends there in a program is the compiler's constant, and not an address."""
    at = end - len(TAIL)
    return at % 16 == 0 and data[at:end] == TAIL and not INTO_A_NAME.search(data[max(0, at - 300):at])


def servers(data):
    """The hosts of Infinity's domains that are not its own services, and public IPv4 addresses written as a server's."""
    program = is_program(data)
    hosts = [m[0] for m in A_GAME.finditer(data)]
    for m in A_HOST.finditer(data):
        if m[1].lower() not in SERVICES and not A_GAME.search(m[0]) and not (program and only_the_tail(data, m.end())):
            hosts.append(m[0])
    ips = [m[0] for m in AN_ADDRESS.finditer(data) if (m[1] or m[3]) and m[2] not in NOT_SERVERS and public(m[2])]
    return sorted({n.decode() for n in hosts + ips})

def in_file(name, data):
    """(name, address) for each address in a file, or in the files of a zip."""
    if name.endswith(".zip"):
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            return [f for n in z.namelist() for f in in_file(f"{name}/{n}", z.read(n))]
    if re.split(r"[\\/]", name)[-1] == "infinity.json":
        # The one exception, for now: Infinity Launchers that are out read where the leaderboards are here alone. It goes
        # when they ask the list too.
        what = json.loads(data)
        what.get("rooms", {}).pop("records", None)
        data = json.dumps(what, ensure_ascii=False).encode()
    return [(name, s) for s in servers(data)]


def files(args):
    if args == ["--sources"]:
        root = pathlib.Path(__file__).resolve().parents[1]
        listed = subprocess.run(["git", "ls-files", "-z"], cwd=root, check=True, capture_output=True).stdout
        return [p for n in listed.decode().split("\0") if n and (p := root / n).is_file()]
    found = []
    for a in map(pathlib.Path, args):
        if not a.exists():
            sys.exit(f"{a} is not there")
        found += [p for p in sorted(a.rglob("*")) if p.is_file()] if a.is_dir() else [a]
    return found


def test():
    # Written apart, or this file would be refused.
    ours, old = b".infinitymp" + b".dev", b".anarqz" + b".dev"
    for good in (b"https://id" + ours, b"https://beholder" + old, b"infinitymp" + b".dev",
                 b"http://127.0.0.1:80", b"1.1.1.1:80", b"version 8.8.8.8", b"https://192.168.1.2"):
        assert not servers(good), good
    for bad in (b"https://mygame" + ours, b"MyGame" + old, b"d" + ours, b"world" + ours, b"http://8.8.8." + b"8", b"8.8.8." + b"8:7000"):
        assert servers(b"\0text " + bad + b"\0"), bad
    # Programs of 16 bytes and then some, so that what is put in begins at a multiple of 16, or so many bytes after one.
    windows = b"MZ".ljust(60, b"\0") + (64).to_bytes(4, "little") + b"PE\0\0".ljust(16, b"\0")
    linux = b"\x7fELF".ljust(16, b"\0")
    for program in (windows, linux):
        def put(before, name, off=0):
            """name, in which the tail begins off bytes after a multiple of 16, with before right in front of it."""
            room = -(len(program) + len(before) + len(name) - len(TAIL)) % 16 + off
            return program + b"\0" * room + before + name + b"\0"
        for before in (b"", b"P_HAS_NO_SECRE", b"yment Require", b"uespemosarenegyl", b"https://id" + ours + b"\0"):
            assert not servers(put(before, TAIL)), before
            assert not servers(put(b"", b"https://id" + ours)) and not servers(put(b"", b"https://id" + ours, 5))
            assert all(servers(put(before, TAIL, off)) for off in range(1, 16)), before
            assert servers((b"a text: " + before).ljust(32) + before.rjust(32) + TAIL), "a tail in a text file"
        for address in (b"https://worl", b"http://worl", b"https://eu.worl", b"wss://me@worl", b"https://"):
            assert servers(put(address, TAIL)), address
        assert servers(put(b"worl", b"d" + old)) and servers(put(b"worl", TAIL.upper()))
        for game in GAMES:
            for name in (game + ours, game + old, game.upper() + ours):
                for before in (b"", b"https://", b"SECRE", b"eu."):
                    assert all(servers(put(before, name, off)) for off in range(16)), (before, name)
                assert servers(b"text " + name)
    assert not is_program(b"MZ is how this text begins".ljust(80)) and not is_program(b"") and not is_program(b"MZ")
    at = "https://mygame" + ours.decode()
    excepted = json.dumps({"rooms": {"records": at}}).encode()
    assert not in_file("x/infinity.json", excepted) and in_file("other.json", excepted)
    assert in_file("infinity.json", json.dumps({"online": {"records": at}}).encode())
    zipped = io.BytesIO()
    with zipfile.ZipFile(zipped, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("infinity.json", excepted)
        z.writestr("mods/a.dll", b"\0" + at.encode())
        z.writestr("mods/b.dll", windows + TAIL)
        z.writestr("mods/b.json", b" " * 16 + TAIL)
    found = [("x.zip/mods/a.dll", at[8:]), ("x.zip/mods/b.json", TAIL.decode())]
    assert in_file("x.zip", zipped.getvalue()) == found
    print("the check sees what it should")


def main(args):
    if args == ["--test"]:
        return test()
    if not args:
        sys.exit(__doc__)
    all_files = files(args)
    if not all_files:
        sys.exit("there is nothing to look at")
    named = [f for p in all_files for f in in_file(str(p), p.read_bytes())]
    for name, address in named:
        print(f"{name}: {address}", file=sys.stderr)
    if named:
        sys.exit("a game server's address is in there: they come from Beholder's list alone")
    print(f"no game server's address in {len(all_files)} files")


main(sys.argv[1:])